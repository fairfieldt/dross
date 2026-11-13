# OnePlus 6 / 6T boot tools

This guide covers the physical-phone boot-image/handoff tools. For the persistent
full desktop and system keyboard on stock QEMU virt, use
[the 6T layout profiles](../aarch64/PHONE.md). The optional
[sdm845-lite model](qemu/README.md) is a separate early bring-up model.

Tools that make and check a phone boot image, and the first image to run on a phone.

The OnePlus 6 (A6003, `enchilada`) booted the native kernel and init on
2026-11-11 using OxygenOS 11.1.2.2 firmware. The C922 recording captured the
console result; Android and authorized ADB returned automatically. See
[the tested build](ENCHILADA.md) and `results/oneplus-6/boot-20261111/`.
The 6T (`fajita`) has not been physically tested by this task. ABL simulation
checks image layout, not hardware operation.

`build_enchilada.py` also builds for the 6T: give it the mainline fajita tree
as `--mainline-dtb` and the same stock v2.1 tree, which both phones' 11.1.2.2
`boot.img` append. The mainline tree names the board; the output is
`dross-fajita.img`. Only the scanout height (2340) and, in the kernel, the
6T DTBO's QUSB2 tuning differ. Inputs and the board comparison are in
`results/oneplus-6t/port-20261112/`.

## Host setup (Pinkerton)

Build on Pinkerton and use its USB connection to the phone. On macOS:

```sh
brew install --cask android-platform-tools
rustup target add aarch64-unknown-none aarch64-unknown-none-softfloat
adb version
fastboot --version
adb devices -l
```

On the phone, enable Developer options by tapping **Build number** seven times
in **Settings → About phone**. Enable **USB debugging** under
**Settings → System → Developer options**, unlock the screen, and accept the
computer's debugging prompt. Select the phone explicitly with `adb -s SERIAL`
when collecting its model, firmware, slot, and battery state. An empty ADB list
with the phone visible in USB inventory means the debugging connection is not
ready; `unauthorized` means the phone still needs to approve the computer.

The build and test commands below need no bootloader changes. QEMU tests need
`qemu-system-aarch64` with HVF. Complete the first-contact checks before sending
an image to the phone. Unlocking erases user data; host setup does not require it.

## Build and test

From `dross/`, with Python 3 and the Rust target `aarch64-unknown-none-softfloat`:

```sh
python3 phone/test_fdt.py        # the committed trees, NOP handling
python3 phone/test_no_map.py     # mainline's 22 no-map regions, and the join with stock's map
python3 phone/test_boot.py       # mkboot to abl_sim, every rejection
python3 phone/test_run.py        # the fastboot wrapper, against a fake
python3 phone/test_stub.py       # builds the stub, runs it under HVF; about 25 s
```

The trees in `phone/fixtures/` are committed, so tests need no Linux tree. `sdm845-oneplus-fajita.dtb` is Linux's, unchanged.
`sdm845-oneplus-fajita-dross.dtb` adds stock's reserved regions, and is the one to boot. To rebuild both, with their provenance
files: `phone/fixtures/build.sh /path/to/linux`. It needs `dtc`.

## Make a boot image

The ramdisk is optional, and is a bundle from `rv64/pack.py`. A bundle holds an entropy seed, so make a fresh one per boot.

```sh
printf 'reboot\n' > target/init.conf
python3 rv64/pack.py target/bundle init=target/aarch64-unknown-none/release/init init.conf=target/init.conf
python3 phone/mkboot.py target/boot.img --kernel target/dross-aarch64.Image \
    --dtb phone/fixtures/sdm845-oneplus-fajita-dross.dtb --ramdisk target/bundle
```

`mkboot.py` writes a gzip Image with the DTB appended, in a header v1 image with page size 4096. A raw Image in v0 or v1 fails
with "DTB offset is NULL". It refuses a kernel `image_size` plus rounded ramdisk over 83.49 MiB (`0x537E000`), a DTB near 2 MiB,
or a DTB that sets `/chosen/bootargs`, because ABL appends its own after a NUL, where a C string reader misses them.

## Check it, and load it as ABL would

```sh
python3 phone/abl_sim.py target/boot.img target/loaded --ram-gib 8
```

A rejection names ABL's function and reason, and says whether the phone would report it over fastboot or just disconnect. It
models the unlocked 11.1.2.2 ABL. The tested enchilada image preserves stock
DTB IDs and phandles so the installed stock DTBO applies without erasing it.

The kernel always enters at `0x80080000`, and ABL never reads `text_offset`. The DTB and ramdisk move with the ramdisk's size:

```
ramdisk = 0x85600000 - (roundup(ramdisk_size, page) + page)
dtb     = ramdisk - (0x200000 + page)
```

With no ramdisk that's `0x855FF000` and `0x853FE000`. So `x0` isn't 2 MiB aligned; take it as given.

The output directory holds `Image` (decompressed), `dtb` (with ABL's edits), `ramdisk` if the image has one, and `load.json`:

| Field | Meaning |
|---|---|
| `kernel`, `dtb` | Files to load, relative to `load.json`. |
| `kernel_entry` | Address to load `kernel` at and enter. `0x80080000`. |
| `dtb_addr` | Address to load `dtb` at, and the value of `x0` at entry. `x1`-`x3` are 0, MMU off. |
| `initrd`, `initrd_addr` | The ramdisk file and its address. Both absent with no ramdisk. |
| `ram` | List of `{"base", "size"}`, in the order `/memory` has them. |

Numbers are JSON integers. The tree gets `/memory` `reg` and `ddr_device_*`, `/chosen` `bootargs`, `rng-seed` (512 bytes),
`kaslr-seed` (8 bytes), `linux,initrd-start` and `-end`, and `splash_region` if present. The seeds are fresh random bytes. The
`ddr_device_*` values, the `bootargs` values and the split of `ram` at 4 GiB are invented, since firmware has the real ones.

## Reserved regions

```sh
python3 phone/no_map.py phone/fixtures/sdm845-oneplus-fajita.dtb
```

Reports the union of mainline's map and stock's, whichever tree it reads:

- 23 `no-map` regions: mainline's 22, plus `0x96500000+0x1800000` over the PIL regions stock moved. With mainline's `cdsp`, that
  span also covers stock's larger `cdsp`. Never map these as RAM.
- 4 reserved without `no-map`: `ramoops`, and stock's `bootloader_log`, `param_mem` and `mtp_mem`. Keep them out of the allocator.
  Reading them is safe.
- The 16 KiB trap windows QEMU needs under HVF, for the `no-map` regions only. Regions that share a 16 KiB page merge into one
  window. The frame at `0x9d400000` stays real RAM, and only the rest of its region traps. A window can include RAM beside a
  region, which the listing shows; a kernel using it would trip a trap that isn't a bug.

`--write DTB` saves the tree with those regions added. `regions`, `mapped_reserved`, `trap_regions` and `windows` can be imported.

## Talk to the phone

Use `run.py` for fastboot on a test unit:

```sh
python3 phone/run.py boot target/boot.img
python3 phone/run.py fastboot getvar current-slot
```

`boot` checks the image with `abl_sim.py`, then treats the `fastboot boot` as the whole session. If it fails, it issues
`fastboot reboot bootloader` while USB answers. If USB dropped after `OKAY`, either the image is running or ABL refused it, and
only a key reset gets the phone back. `fastboot` passes commands on, and denies `oem lock`, `flashing lock` and
`oem select-display-panel`. No fastboot command reads memory or logs, so don't plan on one: use `qdl ramdump` or EUD.

## The stub

```sh
phone/stub/build.sh    # target/phone-stub.Image
```

For the OnePlus 6 (enchilada), use `phone/stub/build.sh enchilada`, which writes
`target/phone-stub-enchilada.Image` with a 1080×2280 framebuffer instead of the
6T's 1080×2340. Test that variant with
`DROSS_PHONE_BOARD=enchilada python3 phone/test_stub.py`. Both variants use
`0x9d400000` and a 4320-byte stride; verify those against the handset before
booting. Selecting the stub geometry does not adapt the 6T device tree or prove
that the 6T firmware assumptions hold on the OnePlus 6. Use an enchilada tree
and the phone's own firmware inventory for that board.

It takes no input: fill the framebuffer at `0x9d400000`, draw one line of hex, wait 10 seconds, and issue PSCI `SYSTEM_RESET`
with `smc`. The image contains no `hvc`. It runs at EL1 with the MMU off, from any 4 KiB-aligned address.

| Screen | Line | Means |
|---|---|---|
| Teal | `CurrentEL MIDR MPIDR CTR` | Running. `CurrentEL` `04` is EL1. |
| Red | `ESR ELR FAR` | An exception. Resets after 10 seconds. |
| Magenta | PSCI's return value | Reset came back. It holds: use the keys. |

It doesn't read the display controller, because a read with a clock off could hang the phone. In Phase 3, read `0x0AE71030` from
a kernel that doesn't start DPU, since Linux turns autorefresh off on takeover. The binary suggests bit 31 set with count 1.

## First contact

The tested OnePlus 6 path is [ENCHILADA.md](ENCHILADA.md). The phases below
describe the earlier 6T proposal in `results/oneplus-6t/reports/`; hardware
acceptance must use the connected handset's actual board and firmware.

### Phase 3: read the phone, with no dross code

1. Verify the variant. Refuse a T-Mobile unit.
2. Unlock. Put both slots on OxygenOS 11.1.2.2. Record the exact firmware build. After an MSM restore, whose newest archived
   package is Android 10, apply the 11.1.2.2 OTA before any test that depends on ABL.
3. Back up `persist`, `modemst1`, `modemst2` and the stock images. Hash them and keep them off the phone.
4. Use authorized `adb reboot bootloader` for software control. A failed test
   needs a verified recovery route before another image is sent.
5. Preserve the installed DTBO and active slot for the native enchilada path.
   Its adapted stock DTB preserves the IDs and phandles required by the overlay.
6. Run `fastboot oem off-mode-charge 0`, so plugging in USB should no longer boot `boot_b`. Unverified on a phone.
7. Boot mainline Linux with `fastboot boot`, using `clk_ignore_unused`. Read `/sys/firmware/fdt`, `dmesg`, `/proc/iomem`, the
   partitions, GIC and SMMU IDs, clock state and `FIFO_IF_DISABLE`. Stay off the forbidden pages: `0x03500000-0x03503fff`,
   `0x03951000-0x03954fff`, `0x00147000` and `0x0014b000`. That list is inferred from Linux's tables, and covered only GCC's
   branch and RCG clocks, so check GDSC and reset registers first.
8. Replace what `abl_sim.py` and the QEMU board assumed with what the phone shows.

### Phase 4: first dross code

Fix a camera on the screen, and keep a person within reach of the keys. Take a battery reading in Android before and after.

```sh
phone/stub/build.sh
python3 phone/mkboot.py target/phone-stub.img --kernel target/phone-stub.Image \
    --dtb phone/fixtures/sdm845-oneplus-fajita-dross.dtb
python3 phone/run.py boot target/phone-stub.img
```

Expect `OKAY`, USB dropping, ABL's orange warning, which doesn't wait on this build, a teal screen with one line of hex, then a
reset 10 seconds later. Keep a photo of each line. The stub should paint and reset in 10 of 10 boots.

| What happens | Likely meaning | Next |
|---|---|---|
| fastboot reports `FAILED` | ABL refused the image | `run.py` ends the session. Compare with `abl_sim.py`, and correct it. |
| Disconnects, screen unchanged, no reset | ABL refused it after USB stopped, the stub died, or writes don't reach the panel | Hold the keys. Read the phone's state from Linux before trying again. |
| Teal with the fill or line frozen part way | Panel updates aren't continuous, against what the binary suggests | Add a display kick, and lean on EUD or UART. |
| Red | The line says which instruction faulted | Fix the stub. |
| Teal, no reset | The stub's delay or PSCI hung | Hold the keys. |

The stub shows the boot core only. Phase 4 also wants ID registers from every core, which it doesn't print.

Then: the EUD test through a patched U-Boot, recording the result either way. Then dross with `fbcon`, its seed from
`/chosen/rng-seed`, and all CPUs, by direct `fastboot boot` from ABL with no U-Boot in the chain. Then one hour of memory stress
with no reset and the display still updating.

## Rules

From the proposal's "Rules from the first boot" and the ABL findings. They hold in every phase.

- Never run `fastboot oem lock` or `flashing lock` with non-stock images. It leaves a RED state that blocks flashing and
  `fastboot boot`, and recovery means EDL.
- Never run `oem select-display-panel`.
- Use firmware for the verified board: `enchilada` for OnePlus 6, `fajita` for
  OnePlus 6T. Never cross-flash board/carrier firmware or downgrade boot firmware.
- Never sweep registers, in dross or in debug dumps.
- Never issue `hvc`. It goes to QHEE with unknown effect.
- Never reset the SMMU. Keep SMRs already valid, so the display keeps scanning.
- Never let `ufsd` see a LUN holding `xbl` or `abl`.
- Never end a panic in `SYSTEM_OFF` on this board.
- Never set `bootargs` in dross's DTB.
- Don't plug USB into a powered-off phone expecting nothing to happen: ABL's off-mode charging can boot the active slot in
  charger mode.
- Don't leave a hung phone overnight with the screen on. Nothing is managing the battery.
