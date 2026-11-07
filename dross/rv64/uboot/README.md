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

```sh
rsync -a rv64/uboot/ voyage.tdf.sh:/storage/work/unmatched-netboot/recipe/
ssh voyage.tdf.sh sh /storage/work/unmatched-netboot/recipe/build-uboot.sh /storage/work/unmatched-netboot
```

The script's header lists the tools it expects. It checks out the pinned commit of the
official repository and fails if a line of `uboot.config` doesn't take effect. That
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
