# Network boot for the Unmatched

`rv64/run-unmatched.py` fetches the Image and bundle over the network by default.
JTAG is used only to reset the board, or for everything with `--jtag-upload`.

1. JTAG resets the board and stock U-Boot stops at its prompt.
2. Stock U-Boot reads this U-Boot from raw card blocks, checks its CRC and starts it
   with `booti`. No firmware, partition or environment changes.
3. This U-Boot gets a DHCP lease from the router, fetches the files by TFTP and checks
   their SHA-256 on the board.
4. It takes fresh entropy over the UART and boots, using the stock DTB that stock U-Boot
   loaded from the card before the chainload.

Stock U-Boot can't do the fetch itself: its GEM reports `TX timeout` on every send,
cause unknown. GRUB would use the same driver.

## Server

`serve.py` runs on `voyage.tdf.sh` only for the run, started by the runner over SSH. It
binds voyage's tailnet address on ports the kernel picks, and the board reaches it with
voyage's LAN address as its gateway. Both addresses are looked up at each run. The files
are sent over SSH and held in memory under random names, and the server exits when the
SSH session ends, so concurrent runs can't collide and nothing stays on voyage.

The board's side of the transfer is cleartext on the LAN. The runner refuses a bundle
with an `entropy.seed` module or any file with a PEM private key. Entropy goes only over
the local UART, and that exchange is left out of the transcript.

## Rebuilding and installing

Copy `rv64/uboot/` to a scratch directory on a Linux x86_64 host and run
`build-uboot.sh WORK`, with `WORK` a scratch directory holding these tools. The build output
goes to `WORK/out/`, and nothing needs installing system-wide. The tested build used:

| Tool | Version | Where |
| --- | --- | --- |
| Cross GCC | 14.2.0, SHA-256 `8c8d2fc9744a498e790fd19f887e6445ceb2b4f8237977e449e9d5c6fc17e42f` | [kernel.org crosstool](https://mirrors.edge.kernel.org/pub/tools/crosstool/files/bin/x86_64/14.2.0/x86_64-gcc-14.2.0-nolibc-riscv64-linux.tar.xz), unpacked in `WORK/tools/` |
| bison | 3.8.2 (Debian `2:3.8.2+dfsg-1+b2`) | `dpkg -x` into `WORK/tools/root/` |
| flex | 2.6.4 (Debian `2.6.4-8.2+b4`) | `dpkg -x` into `WORK/tools/root/` |
| Host GCC, make, m4, Python | 14.2.0, 4.4.1, 1.4.19, 3.13.5 | Debian 13 |

The script clones and checks out the pinned commit of the
official repository, applies `keep-link.patch`, and fails if a line of `uboot.config` doesn't take effect. That
fragment removes the ability to write the card, the flash, the EEPROM or the environment.

LBA 62000000..62199999 is reserved for this. `install.py IMAGE --lba LBA --port PORT
--evidence NEW_DIR`, under the board lock, writes the build there. It stops if the blocks
hold anything but zeros or an earlier copy. It prints the two values to put in `netboot.py`,
with the LBA. Use a new LBA for a new build, so existing checkouts keep booting from theirs:
62000000 has the first build and 62002048 the current one.

## Times

Measured on the board, from `results/rv64-netboot-20261106/`. Reset to `booti` is 12.4 to
12.6 s: about 8.3 s of firmware before the stock prompt, 2.7 s for the link's first
negotiation, and the rest U-Boot commands. A 456 KiB Image takes 0.05 s to fetch, and 77 MiB
takes 0.83 s, plus about 3 s to hash. JTAG took 32.7 s to `booti` with a 1.2 MiB Image.
