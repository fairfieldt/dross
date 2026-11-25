#!/usr/bin/env python3
"""Symbolize a dross log's crash, panic, lockup and thread-dump reports: each code address becomes a function and a
source line, with the unstripped ELFs a build left (see DIAGNOSTICS.md).

  python3 tools/symbolize.py LOG [--kernel ELF] [--program NAME=ELF ...] [--search DIR ...]

LOG is a serial log, a `cargo xtask run` kmsg.log, or logd's /disk/log/kernel*.log copied from the device.

Which ELF goes with an address:
  crash: pid P NAME ...          NAME's (--program NAME=ELF, else a file NAME under a --search directory)
  threads: pid P NAME tid ...    the same, for the lines `threads:   tid ...` after it (sched::dump_blocked)
  lockup: cpuN runs pid P NAME   the same, for its `called from pc` line
  panic stack: kernel text S-E   the kernel's (--kernel); S places it against the ELF's _start

Native programs and static Unix programs run where they are linked, so an address inside an ELF's loaded segments is
looked up as it is. unixd also shows each address of a Unix program with its offset in the memory mapped there,
`0xADDR(+0xOFFSET)`: for a library the dynamic linker mapped that is a file offset, which the ELF's program headers
turn into its own address. A Unix program's libraries are other files: give them as --program too (the first ELF
that places the address is used, so list the program first).

Default --search directories: target/aarch64-unknown-none/release and desktop/target/aarch64-unknown-none/release
under dross/, which hold the unstripped native programs (stripped copies go into images).
"""
import argparse
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ADDRESS = re.compile(r'0x([0-9a-f]+)(?:\(\+0x([0-9a-f]+)\))?')


def tool(name):
    """An LLVM tool: on PATH, in the Rust toolchain's llvm-tools, or Homebrew's LLVM."""
    found = shutil.which(name)
    if found:
        return found
    sysroot = subprocess.run(['rustc', '--print', 'sysroot'], capture_output=True, text=True).stdout.strip()
    for candidate in [*Path(sysroot or '/nonexistent').glob(f'lib/rustlib/*/bin/{name}'),
                      Path('/opt/homebrew/opt/llvm/bin') / name, Path('/usr/local/opt/llvm/bin') / name]:
        if candidate.exists():
            return str(candidate)
    sys.exit(f'symbolize: no {name}; install LLVM (brew install llvm) or rustup component add llvm-tools')


def loads(elf):
    """An ELF64's PT_LOAD segments as (file offset, virtual address, file size)."""
    data = Path(elf).read_bytes()
    if data[:4] != b'\x7fELF' or data[4] != 2:
        raise ValueError(f'{elf}: not an ELF64')
    phoff, = struct.unpack_from('<Q', data, 0x20)
    phentsize, phnum = struct.unpack_from('<HH', data, 0x36)
    segments = []
    for i in range(phnum):
        kind, _, offset, vaddr, _, filesz = struct.unpack_from('<IIQQQQ', data, phoff + i * phentsize)
        if kind == 1:
            segments.append((offset, vaddr, filesz))
    return segments


def symbol(elf, name):
    out = subprocess.run([tool('llvm-nm'), '--defined-only', str(elf)], capture_output=True, text=True).stdout
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 3 and parts[2] == name:
            return int(parts[0], 16)
    return None


class Symbolizer:
    def __init__(self, programs, searches, kernel):
        self.programs = programs
        self.searches = searches
        self.kernel = kernel
        self.kernel_slide = 0
        self.cache = {}

    def elf_for(self, name):
        if name in self.programs:
            return self.programs[name]
        for directory in self.searches:
            candidate = Path(directory) / name
            if candidate.is_file():
                return [candidate]
        return []

    def lookup(self, elf, addresses):
        """Function and source line for each address in `elf`, in order."""
        key = (str(elf), tuple(addresses))
        if key not in self.cache:
            out = subprocess.run([tool('llvm-symbolizer'), '--obj', str(elf), '--functions=linkage', '--demangle',
                                  '--inlining=false', *[hex(a) for a in addresses]], capture_output=True, text=True).stdout
            blocks = [b.strip().splitlines() for b in out.strip().split('\n\n')] if out.strip() else []
            self.cache[key] = [' at '.join(b[:2]) if b else '??' for b in blocks]
        return self.cache[key]

    def resolve(self, elves, address, offset):
        """(ELF, its own address) for a logged address. An address inside an ELF's loaded segments is that ELF's
        (linked where it runs: native programs, static Unix programs). Otherwise unixd's offset places it: for a
        library the dynamic linker mapped, the offset is into its file; for a segment unixd's loader placed (a
        position-independent program, the dynamic linker), it is from the segment's first page."""
        if not elves:
            return None, address
        for elf in elves:
            if any(vaddr <= address < vaddr + size for _, vaddr, size in loads(elf)):
                return elf, address
        if offset is None:
            return None, address
        for elf in elves:
            for file_offset, vaddr, size in loads(elf):
                if file_offset <= offset < file_offset + size:
                    return elf, vaddr + (offset - file_offset)
        return None, address

    def annotate(self, line, elves, kernel=False):
        found = [(int(m[1], 16), int(m[2], 16) if m[2] else None) for m in ADDRESS.finditer(line.split(':', 1)[-1])]
        if not found:
            return []
        out = []
        for address, offset in found:
            if kernel:
                elf, at = (self.kernel, address - self.kernel_slide) if self.kernel else (None, address)
            else:
                elf, at = self.resolve(elves, address, offset)
            if elf is None:
                continue
            name = self.lookup(elf, [at])[0]
            if name.startswith('??'):
                continue
            out.append(f'    {address:#x} {name} [{Path(elf).name}]')
        return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('log', type=Path)
    parser.add_argument('--kernel', type=Path, help="the kernel's unstripped ELF (target/aarch64-unknown-none-softfloat/"
                                                     "release/dross for an AArch64 build)")
    parser.add_argument('--program', action='append', default=[], metavar='NAME=ELF',
                        help="a program's unstripped ELF (repeat; several for one NAME: the program, then its libraries)")
    parser.add_argument('--search', action='append', type=Path, help='directories holding ELFs named as their programs')
    args = parser.parse_args()
    programs = {}
    for item in args.program:
        name, _, elf = item.partition('=')
        programs.setdefault(name, []).append(Path(elf))
    searches = args.search or [ROOT / 'target/aarch64-unknown-none/release',
                               ROOT / 'desktop/target/aarch64-unknown-none/release']
    s = Symbolizer(programs, searches, args.kernel)
    current = []
    for raw in args.log.read_text(errors='replace').splitlines():
        line = raw.rstrip('\r')
        print(line)
        if m := re.search(r'panic stack: kernel text 0x([0-9a-f]+)-', line):
            start = symbol(args.kernel, '_start') if args.kernel else None
            s.kernel_slide = int(m[1], 16) - start if start is not None else 0
            # Only the code addresses after the colon, not the text bounds.
            for out in s.annotate('x:' + line.split('):', 1)[-1], [], kernel=True):
                print(out)
            continue
        if m := re.search(r'(?:crash|threads): pid \d+ (\S+)', line) or re.search(r'lockup: cpu\d+ runs pid \d+ (\S+)', line):
            current = s.elf_for(m[1])
            if 'crash: ' in line:
                # The first line's pc.
                for out in s.annotate(line.split(' at pc', 1)[-1].split(', address')[0], current):
                    print(out)
            continue
        if re.search(r'crash:   (frames|code on its stack)|threads:   tid|lockup: cpu\d+   tid', line):
            for out in s.annotate(line, current):
                print(out)


if __name__ == '__main__':
    main()
