#!/usr/bin/env python3
"""The Unmatched's boot firmware on its microSD: save it, put a new OpenSBI in its U-Boot FIT, and write that FIT.

  backup --evidence NEW_DIR              SPL, the U-Boot FIT and both GPT copies, read on the board, CRC-checked
  make-itb BACKUP_DIR FW_DYNAMIC --out NEW.itb
                                         the saved FIT with its OpenSBI swapped (build-opensbi.sh), nothing else
  install NEW.itb --backup BACKUP_DIR --evidence NEW_DIR
                                         writes only the FIT partition, if the card still holds the saved FIT;
                                         reads it back, checks the GPT, resets and waits for the new OpenSBI's banner

Run backup and install on Five's controller under its gpuq lease and the board lock:
  gpuq --on five run TICKET -- unmatched-board run --name NAME --class normal --seconds 900 -- python3 firmware.py ...
README.md is the procedure, and how to put the saved firmware back."""
import argparse
import binascii
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent
RV64 = HERE.parent
sys.path.insert(0, str(RV64))
sys.path.insert(0, str(RV64.parent / 'stability'))
import netboot  # noqa: E402
import fit  # noqa: E402

BLOCK = 512
SCRATCH = 0x90000000
GPT_COPIES = ((0, 34), (62333919, 33))
# The card's firmware partitions (GPT, read on the board): SiFive's SPL and U-Boot FIT type GUIDs.
SPL = {'start': 34, 'blocks': 2048, 'type': '5b193300-fc78-40cd-8002-e86c45580b47'}
ITB = {'start': 2082, 'blocks': 8192, 'type': '2e54b353-1271-4842-806f-e436d6af6985'}


def crc(data):
    return binascii.crc32(data) & 0xffffffff


class Board:
    def __init__(self, evidence):
        import five_run
        self.port = five_run.Backend.discover_uart()
        self.config = RV64 / 'unmatched.cfg'
        self.evidence = evidence
        self.log = (evidence / 'console.log').open('xb')
        self.debug = (evidence / 'openocd.log').open('xb')
        self.console = netboot.Console(self.port, self.log)

    def jtag(self, script, timeout=600):
        subprocess.run(['openocd', '-f', str(self.config), '-c', script], check=True, timeout=timeout,
                       stdout=self.debug, stderr=subprocess.STDOUT)

    def monitor(self, action, timeout=600):
        self.jtag('init; targets riscv.cpu0; halt; ' + action + '; resume; shutdown', timeout)
        self.console.write(b'\r'); self.console.until(b'=> ', 5)

    def reset_to_prompt(self):
        self.jtag('init; reset run; shutdown', 30)
        self.console.start_of_boot(30)
        text = self.console.until(b'Hit any key to stop autoboot', 30)
        self.console.write(b'\r'); self.console.until(b'=> ', 5)
        return text

    def command(self, text, timeout=60):
        return self.console.command(text, timeout)

    def board_crc(self, address, size):
        found = re.search(rb'==>\s*([0-9a-fA-F]{8})', self.command(f'crc32 0x{address:x} {size:x}', 120))
        if found is None:
            raise RuntimeError('no CRC from the board')
        return int(found[1], 16)

    def read(self, lba, count, address=SCRATCH):
        if b'read: OK' not in self.command(f'mmc read 0x{address:x} {lba:x} {count:x}', 120):
            raise RuntimeError(f'could not read LBA {lba}')

    def save(self, lba, count, path):
        """Blocks from the card to a file here, checked against the board's CRC of them."""
        self.read(lba, count)
        board = self.board_crc(SCRATCH, count * BLOCK)
        self.monitor(f'dump_image {{{path.resolve()}}} 0x{SCRATCH:x} {count * BLOCK}')
        if crc(path.read_bytes()) != board:
            raise RuntimeError(f'{path.name}: saved bytes differ from the board CRC')
        return board

    def gpt_crcs(self):
        out = []
        for lba, count in GPT_COPIES:
            self.read(lba, count)
            out.append(self.board_crc(SCRATCH, count * BLOCK))
        return out

    def check_partitions(self):
        """The card's partitions 1 and 2 are where and what this tool expects."""
        self.command('mmc dev 0')
        text = self.command('mmc part').decode(errors='replace').lower()
        for number, part in ((1, SPL), (2, ITB)):
            pattern = rf'\s{number}\s+0x{part["start"]:08x}\s+0x{part["start"] + part["blocks"] - 1:08x}'
            if not re.search(pattern, text) or part['type'] not in text:
                raise RuntimeError(f'partition {number} is not at {part["start"]}+{part["blocks"]} with type '
                                   f'{part["type"]}:\n{text}')

    def close(self):
        self.console.close(); self.log.close(); self.debug.close()


def backup(args):
    args.evidence.mkdir(parents=True)
    board = Board(args.evidence)
    try:
        banner = board.reset_to_prompt()
        board.check_partitions()
        record = {'banner': banner.decode(errors='replace')[-2000:], 'gpt_crc32': board.gpt_crcs()}
        record['spl_crc32'] = board.save(SPL['start'], SPL['blocks'], args.evidence / 'spl.bin')
        record['itb_crc32'] = board.save(ITB['start'], ITB['blocks'], args.evidence / 'itb-partition.bin')
        (args.evidence / 'backup.json').write_text(json.dumps(record, indent=2) + '\n')
    finally:
        board.close()
    print(f'saved in {args.evidence}')


def itb_from_partition(partition):
    total = int.from_bytes(partition[4:8], 'big')
    _, root, _, _ = fit.parse(partition)
    # External data follows the tree; the FIT's real end is its last image's end.
    end = total
    for c in root.child('images').children:
        if c.get('data-offset') is not None:
            end = max(end, fit.align(total) + fit.u32(c.get('data-offset')) + fit.u32(c.get('data-size')))
    return partition[:end]


def make_itb(args):
    partition = (args.backup / 'itb-partition.bin').read_bytes()
    old = itb_from_partition(partition)
    if fit.roundtrip(old) != old:
        raise SystemExit('the saved FIT does not re-serialize byte for byte; not editing it')
    print('saved FIT:\n' + fit.describe(old))
    _, root, _, _ = fit.parse(old)
    names = [c.name for c in root.child('images').children
             if (c.get('type') or b'').rstrip(b'\0') == b'firmware' or 'opensbi' in c.name.lower()]
    if len(names) != 1:
        raise SystemExit(f'expected one OpenSBI (firmware) image, found {names}')
    new = fit.replace_image(old, names[0], args.fw_dynamic.read_bytes())
    changed = {names[0]}
    # U-Boot and its tree go with OpenSBI: U-Boot 2021.01 reads the CLINT's mtime itself, which a current OpenSBI's
    # PMP refuses S-mode (README.md). The U-Boot image carries its own tree (u-boot-dtb.bin, OF_SEPARATE).
    if args.uboot is not None and args.uboot.stat().st_size % 8:
        # SPL puts the tree right after this image and reads it there: an unaligned end faults (Load address
        # misaligned). Use u-boot-nodtb.bin, whose end is where U-Boot looks for the tree SPL appends.
        raise SystemExit(f'{args.uboot}: {args.uboot.stat().st_size} bytes, not a multiple of 8; use u-boot-nodtb.bin')
    for option, kind in ((args.uboot, 'standalone'), (args.fdt, 'flat_dt')):
        if option is None:
            continue
        found = [c.name for c in root.child('images').children if (c.get('type') or b'').rstrip(b'\0') == kind.encode()]
        if len(found) != 1:
            raise SystemExit(f'expected one {kind} image, found {found}')
        new = fit.replace_image(new, found[0], option.read_bytes())
        changed.add(found[0])
    if len(new) > ITB['blocks'] * BLOCK:
        raise SystemExit('the new FIT does not fit its partition')
    for c in root.child('images').children:
        if c.name not in changed and fit.image_data(new, fit.parse(new)[1].child('images').child(c.name)) != fit.image_data(old, c):
            raise SystemExit(f'{c.name} changed; only {sorted(changed)} may')
    args.out.write_bytes(new)
    print('new FIT:\n' + fit.describe(new))
    print(f'{args.out}: {len(new)} bytes, crc32 {crc(new):08x}')


def write_itb(board, new, before):
    """Uploads the FIT, writes it over the FIT partition's first blocks, reads it back and checks the GPT."""
    count = (len(new) + BLOCK - 1) // BLOCK
    load = netboot.UBOOT_LOAD
    path = board.evidence / 'upload.itb'
    path.write_bytes(new)
    board.monitor(f'load_image {{{path.resolve()}}} 0x{load:x} bin')
    if board.board_crc(load, len(new)) != crc(new):
        raise RuntimeError('upload CRC mismatch; card not written')
    if b'written: OK' not in board.command(f'mmc write 0x{load:x} {ITB["start"]:x} {count:x}', 120):
        raise RuntimeError('card write failed: restore the backup (README.md)')
    board.read(ITB['start'], count)
    if board.board_crc(SCRATCH, len(new)) != crc(new):
        raise RuntimeError('card readback mismatch: restore the backup (README.md)')
    if board.gpt_crcs() != before:
        raise RuntimeError('GPT copies changed: needs a person')
    return count


def recover(args):
    """A board whose card firmware no longer reaches a prompt: start a U-Boot from RAM over JTAG on the hart running
    the broken one (SPL and OpenSBI must still run, as DRAM needs SPL), stop its autoboot, write the FIT and reset."""
    new = args.itb.read_bytes()
    record = json.loads((args.backup / 'backup.json').read_text())
    args.evidence.mkdir(parents=True)
    board = Board(args.evidence)
    try:
        images = (f'load_image {{{args.uboot.resolve()}}} 0x80200000 bin; '
                  f'load_image {{{args.fdt.resolve()}}} 0x88000000 bin; ')
        if args.opensbi is None:
            # OpenSBI runs (SPL started it): start U-Boot in S-mode on the hart running the broken one.
            start = f'targets riscv.cpu{args.hart}; halt; {images}reg pc 0x80200000; reg a0 {args.hart}; reg a1 0x88000000; '
        else:
            # SPL stopped before OpenSBI (DRAM is up): hold the other harts, and start OpenSBI in M-mode with a
            # fw_dynamic handoff to U-Boot in S-mode, as SPL would.
            info = args.evidence / 'fw_dynamic_info.bin'
            info.write_bytes(struct.pack('<6Q', 0x4942534f, 2, 0x80200000, 1, 0, args.hart))
            others = ''.join(f'targets riscv.cpu{h}; halt; ' for h in range(0, 5))
            start = (f'{others}targets riscv.cpu{args.hart}; load_image {{{args.opensbi.resolve()}}} 0x80000000 bin; '
                     f'{images}load_image {{{info.resolve()}}} 0x88100000 bin; '
                     f'reg pc 0x80000000; reg a0 {args.hart}; reg a1 0x88000000; reg a2 0x88100000; ')
        # OpenSBI probes for semihosting with an ebreak: with the debugger's ebreak-to-debug-mode on, that halts the
        # hart for good once OpenOCD exits. Let ebreaks trap normally.
        board.jtag(f'init; {start}riscv set_ebreakm off; riscv set_ebreaks off; riscv set_ebreaku off; resume; shutdown', 300)
        board.console.until(b'Hit any key to stop autoboot', 60)
        board.console.write(b'\r'); board.console.until(b'=> ', 5)
        board.check_partitions()
        before = board.gpt_crcs()
        if before != record['gpt_crc32']:
            raise RuntimeError('the GPT changed since the backup; not writing')
        count = write_itb(board, new, before)
        banner = board.reset_to_prompt().decode(errors='replace')
        (args.evidence / 'boot-after.txt').write_text(banner)
        print(f'written {count} blocks at {ITB["start"]}; booted from the card to the U-Boot prompt')
    finally:
        board.close()


def install(args):
    new = args.itb.read_bytes()
    record = json.loads((args.backup / 'backup.json').read_text())
    saved = (args.backup / 'itb-partition.bin').read_bytes()
    args.evidence.mkdir(parents=True)
    board = Board(args.evidence)
    try:
        board.reset_to_prompt()
        board.check_partitions()
        board.read(ITB['start'], ITB['blocks'])
        if board.board_crc(SCRATCH, ITB['blocks'] * BLOCK) != record['itb_crc32']:
            raise RuntimeError('the card no longer holds the saved FIT; not writing')
        before = board.gpt_crcs()
        if before != record['gpt_crc32']:
            raise RuntimeError('the GPT changed since the backup; not writing')
        count = write_itb(board, new, before)
        banner = board.reset_to_prompt().decode(errors='replace')
        (args.evidence / 'boot-after.txt').write_text(banner)
        version = re.search(r'OpenSBI (v[0-9][^\s]*)', banner)
        print(f'written {count} blocks at {ITB["start"]}; booted to the U-Boot prompt; OpenSBI '
              f'{version[1] if version else "banner not seen"}')
    finally:
        board.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    p = commands.add_parser('backup'); p.add_argument('--evidence', type=Path, required=True)
    p = commands.add_parser('make-itb'); p.add_argument('backup', type=Path); p.add_argument('fw_dynamic', type=Path)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--uboot', type=Path, help="U-Boot proper with its tree appended (u-boot-dtb.bin)")
    p.add_argument('--fdt', type=Path, help='the tree OpenSBI gets (U-Boot\'s dts/dt.dtb)')
    p = commands.add_parser('recover'); p.add_argument('itb', type=Path); p.add_argument('--backup', type=Path, required=True)
    p.add_argument('--uboot', type=Path, required=True, help='a U-Boot that runs on the card\'s OpenSBI (u-boot-dtb.bin)')
    p.add_argument('--fdt', type=Path, required=True); p.add_argument('--hart', type=int, required=True)
    p.add_argument('--opensbi', type=Path, help='start this fw_dynamic too, where SPL no longer reaches OpenSBI')
    p.add_argument('--evidence', type=Path, required=True)
    p = commands.add_parser('install'); p.add_argument('itb', type=Path); p.add_argument('--backup', type=Path, required=True)
    p.add_argument('--evidence', type=Path, required=True)
    args = parser.parse_args()
    {'backup': backup, 'make-itb': make_itb, 'install': install, 'recover': recover}[args.command](args)


if __name__ == '__main__':
    main()
