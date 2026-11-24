# Five's card firmware

The Unmatched (Five) boots from its microSD: SPL (partition 1, blocks 34..2081) brings up DRAM and loads the U-Boot
FIT (partition 2, blocks 2082..10273), which holds OpenSBI, U-Boot and the device tree. `rv64/uboot/` is the separate
network U-Boot that this U-Boot chainloads for `cargo xtask run five`.

## What is on the card (since 2026-11-23)

| Part | Version | Why |
| --- | --- | --- |
| SPL | SiFive's 2021.01 (unchanged) | brings up DRAM; nothing needs it changed |
| OpenSBI | v1.9, `build.sh` | SBI System Reset: a shell's `reboot` and the launcher's Restart reset the board through the DA9063 PMIC |
| U-Boot | v2026.10, `build.sh` | U-Boot 2021.01 reads the CLINT's `mtime` itself, which a current OpenSBI's PMP refuses S-mode (`Load access fault`, TVAL `0x200bff8`) |
| Device tree | U-Boot v2026.10's (upstream Linux's) | the tree OpenSBI and U-Boot get; Dross gets U-Boot's through the netboot chain |

The FIT keeps the 2021 layout (`firmware.py make-itb` swaps the three images in it), so the 2021 SPL loads it as before.

**This firmware cannot power the board off.** Nothing can power the A00 on again without a person at its power button
(AC alone doesn't), so `no-power-off.patch` refuses the PMIC's power-off and `build.sh` leaves out the GPIO
power-off driver (upstream's tree has a `gpio-poweroff` line). A shutdown request returns, and Dross halts with
`rv64: shutdown unavailable; halted`, which every runner waits for. OpenSBI's banner says `Platform Reboot Device:
da9063-reset` and `Platform Shutdown Device: ---`. Keep it that way.

## Building

On a Linux x86_64 host with bison and flex (voyage): `build.sh WORK`. It takes the kernel.org cross compiler through the
input store (`tools/pinned.py`), and checks out OpenSBI and U-Boot at pinned commits. It writes `WORK/out/`:
`fw_dynamic.bin`, `u-boot-nodtb.bin`, `u-boot-dtb.bin` (to start from RAM), `dt.dtb` and U-Boot's config. Builds are
reproducible.

## Installing

On pinkerton, Five's controller, under Five's lease and the board lock:

```sh
gpuq --on five run TICKET -- unmatched-board run --name NAME --class normal --seconds 900 -- \
  python3 rv64/firmware/firmware.py backup --evidence results/five-firmware-DATE/backup
python3 rv64/firmware/firmware.py make-itb results/five-firmware-DATE/backup out/fw_dynamic.bin \
  --uboot out/u-boot-nodtb.bin --fdt out/dt.dtb --out NEW.itb
gpuq --on five run TICKET -- unmatched-board run ... -- \
  python3 rv64/firmware/firmware.py install NEW.itb --backup results/five-firmware-DATE/backup --evidence DIR
```

`install` writes only the FIT partition, and only if the card still holds the backed-up FIT. It reads the write back,
checks both GPT copies, then resets and waits for the U-Boot prompt. Use `u-boot-nodtb.bin` in the FIT: SPL puts the
tree right after U-Boot and reads it there, so a U-Boot image whose length isn't a multiple of 8 faults SPL (`Load
address misaligned`). `make-itb` refuses one.

## When the card no longer reaches a prompt

If SPL still runs, DRAM is up and JTAG can start firmware from RAM. Find the harts with OpenOCD (`echo [reg pc]` on
`riscv.cpu0`..`4`); the S7 is hart 0, and U-Boot runs on a U74 (1..4). Then:

```sh
python3 rv64/firmware/firmware.py recover GOOD.itb --backup BACKUP --uboot out/u-boot-dtb.bin --fdt out/dt.dtb \
  --hart 1 [--opensbi out/fw_dynamic.bin] --evidence DIR
```

Without `--opensbi`, the card's OpenSBI is running, and U-Boot starts in S-mode on the hart that ran the broken one.
With it, SPL stopped before OpenSBI: every hart is held, and OpenSBI starts in M-mode on `--hart` with a `fw_dynamic`
handoff to U-Boot. Either way `recover` stops U-Boot's autoboot, writes the FIT, and resets. It turns off OpenOCD's
ebreak-to-debug-mode first: OpenSBI probes for semihosting with an `ebreak`, which would otherwise halt the hart for
good. To go back to the 2021 firmware, `recover` (or `install`) the backup's own FIT, the start of
`itb-partition.bin` (`firmware.itb_from_partition`).

The 2026-11-23 install, its two recoveries and the 2021 backup are in `results/five-firmware-20261123/`.
