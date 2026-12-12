#!/usr/bin/env python3
"""Finds instructions a Pentium lacks in 32-bit x86 programs, objects and archives: what a compiler or a library's
assembly put in that the i586 targets (i586/README.md) must not have.

    check-instructions.py FILE...

Reads every instruction of each file's code (llvm-objdump, from the Rust toolchain's llvm-tools) and judges it by its
opcode, not its name: the two-byte opcodes a Pentium has are few, and everything later (CMOV, MMX, SSE, the multi-byte
NOP, SYSENTER, FCOMI, FCMOV, FISTTP) lies outside them. Prints each one found with its place, and exits 1 if any was.
QEMU's `-cpu pentium` under TCG faults on the same instructions, but only on the ones a run reaches."""
import re
import subprocess
import sys
from pathlib import Path

PREFIXES = {0x26, 0x2e, 0x36, 0x3e, 0x64, 0x65, 0x66, 0x67, 0xf0, 0xf2, 0xf3}
# After 0F: system tables and control (00-03, 06, 08, 09, 20-23), UD2 (0B), WRMSR, RDTSC and RDMSR (30-32),
# Jcc and SETcc (80-9F), FS and GS stack moves, CPUID, BT, SHLD (A0-A5), the same for GS with RSM, BTS, SHRD (A8-AD),
# IMUL (AF), CMPXCHG, LSS, BTR, LFS, LGS, MOVZX (B0-B7), the bit group, BTC, BSF, BSR, MOVSX (BA-BF), XADD (C0, C1),
# CMPXCHG8B (C7, checked below) and BSWAP (C8-CF).
TWO_BYTE = ({0x00, 0x01, 0x02, 0x03, 0x06, 0x08, 0x09, 0x0b, 0x20, 0x21, 0x22, 0x23, 0x30, 0x31, 0x32, 0xaf, 0xc0, 0xc1, 0xc7}
            | set(range(0x80, 0xa6)) | set(range(0xa8, 0xae)) | set(range(0xb0, 0xb8)) | set(range(0xba, 0xc0))
            | set(range(0xc8, 0xd0)))
# llvm-objdump's line for an instruction, up to the tab before its name: the address and the bytes.
LINE = re.compile(r'^\s*([0-9a-f]+):((?: [0-9a-f]{2})+)\s*$')


def lacking(code):
    """Why a Pentium lacks the instruction with these bytes, or None if it has it."""
    at = 0
    while at < len(code) and code[at] in PREFIXES:
        at += 1
    if at >= len(code):
        return None
    opcode, rest = code[at], code[at + 1:]
    modrm = rest[0] if rest else 0
    register, direct = (modrm >> 3) & 7, modrm >= 0xc0
    if opcode == 0x0f:
        if not rest:
            return None
        second, modrm = rest[0], rest[1] if len(rest) > 1 else 0
        if second not in TWO_BYTE:
            return f'opcode 0F {second:02X}'
        if second == 0x01 and modrm >= 0xc0 and (modrm >> 3) & 7 not in (4, 6):
            return f'opcode 0F 01 {modrm:02X}'
        if second == 0xc7 and ((modrm >> 3) & 7 != 1 or modrm >= 0xc0):
            return f'opcode 0F C7 /{(modrm >> 3) & 7}'
        # F3 before BSR is LZCNT, which counts from the other end. Before BSF it is TZCNT, which a CPU without it runs
        # as BSF: compilers write that form where the two agree, so it is not one a Pentium lacks.
        if second == 0xbd and 0xf3 in code[:at]:
            return 'opcode F3 0F BD (LZCNT)'
        return None
    # The x87 instructions the Pentium Pro added: FCMOVcc, FCOMI and its kin, and SSE3's FISTTP.
    if opcode in (0xda, 0xdb) and direct and (modrm < 0xe0 or (opcode == 0xdb and 0xe8 <= modrm < 0xf8)):
        return 'FCMOVcc' if modrm < 0xe0 else 'FCOMI or FUCOMI'
    if opcode == 0xdf and direct and 0xe8 <= modrm < 0xf8:
        return 'FCOMIP or FUCOMIP'
    if opcode in (0xdb, 0xdd, 0xdf) and not direct and register == 1:
        return 'FISTTP'
    # VEX, EVEX and XOP forms, which in 32-bit code are told from LES, LDS, BOUND and POP by a register operand.
    if opcode in (0xc4, 0xc5, 0x62) and direct:
        return f'opcode {opcode:02X} with a register operand (VEX or EVEX)'
    if opcode == 0x8f and register != 0:
        return 'opcode 8F (XOP)'
    return None


def objdump():
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    found = next(sysroot.glob('lib/rustlib/*/bin/llvm-objdump'), None)
    if found is None:
        raise SystemExit('no llvm-objdump: rustup component add llvm-tools')
    return found


def check(path, tool):
    """[(place, instruction, reason)] for the file's instructions a Pentium lacks, and how many it read."""
    run = subprocess.run([tool, '-d', '--no-print-imm-hex', str(path)], capture_output=True, text=True)
    if run.returncode:
        raise SystemExit(run.stderr.strip() or f'{path}: llvm-objdump failed')
    listing = run.stdout
    if 'elf32-i386' not in listing:
        raise SystemExit(f'{path}: not 32-bit x86 code')
    found, count, symbol = [], 0, ''
    for line in listing.splitlines():
        if line.endswith('>:'):
            symbol = line.split('<', 1)[1][:-2]
            continue
        head, _, text = line.partition('\t')
        match = LINE.match(head)
        if not match:
            continue
        count += 1
        reason = lacking(bytes.fromhex(match[2].replace(' ', '')))
        if reason:
            found.append((f'{match[1]} in {symbol}' if symbol else match[1], text.replace('\t', ' '), reason))
    return found, count


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    tool, failed = objdump(), False
    for path in sys.argv[1:]:
        found, count = check(path, tool)
        for place, instruction, reason in found:
            print(f'{path}: {place}: {instruction} ({reason})')
        print(f'{path}: {count} instructions, {len(found)} a Pentium lacks')
        failed |= bool(found) or count == 0
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
