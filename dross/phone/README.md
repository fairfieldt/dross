# OnePlus 6T (fajita)

Tools that make and check a phone boot image, and the first image to run on a phone.

**Nothing here has run on a phone.** Every rule about ABL, the Android bootloader, comes from Qualcomm's reference source
(`LA.UM.7.3.c25-02600-sdm845.0`), not OnePlus's binary, so a pass from `abl_sim.py` means only that an image satisfies our
reading of that source. The stub has run only on QEMU `virt` under HVF. The first boot tests all of it.

## Build and test

From `dross/`, with Python 3 and the Rust target `aarch64-unknown-none-softfloat`:

```sh
python3 phone/test_fdt.py        # the committed tree, NOP handling
python3 phone/test_no_map.py     # 22 no-map regions, 328.35 MiB
python3 phone/test_boot.py       # mkboot to abl_sim, every rejection
python3 phone/test_stub.py       # builds the stub, runs it under HVF; about 25 s
```

`phone/fixtures/sdm845-oneplus-fajita.dtb` is committed, so tests need no Linux tree. To rebuild it, and its provenance file:
`phone/fixtures/build.sh /path/to/linux`. It needs `dtc`.

## Make a boot image

The ramdisk is optional, and is a bundle from `rv64/pack.py`. A bundle holds an entropy seed, so make a fresh one per boot.

```sh
python3 rv64/pack.py target/bundle init=target/aarch64-modules/rv-smoke.elf
python3 phone/mkboot.py target/boot.img --kernel target/dross-aarch64.Image \
    --dtb phone/fixtures/sdm845-oneplus-fajita.dtb --ramdisk target/bundle
```

`mkboot.py` writes a gzip Image with the DTB appended, in a header v1 image with page size 4096. It refuses a kernel
`image_size` of 49.5 MiB or more, a DTB near 2 MiB, or a ramdisk over 35 MiB.

## Check it, and load it as ABL would

```sh
python3 phone/abl_sim.py target/boot.img target/loaded --ram-gib 8
```

A rejection names ABL's function and reason, and says whether the phone would report it over fastboot or just disconnect.
It assumes an unlocked phone and an erased `dtbo` on the active slot.

The directory holds `Image` (decompressed), `dtb` (with ABL's edits), `ramdisk` if the image has one, and `load.json`:

| Field | Meaning |
|---|---|
| `entry` | Address to load `Image` at and enter. Always RAM base + `0x80000`, `0x80080000`, whatever `text_offset` says. |
| `dtb_addr` | Address to load `dtb` at, and the value of `x0` at entry. `x1`-`x3` are 0, MMU off. |
| `initrd_addr` | Address to load `ramdisk` at, or `null` with no ramdisk. |
| `initrd_size` | Bytes of `ramdisk`, the same range as `linux,initrd-start` and `-end`. 0 with no ramdisk. |
| `ram` | List of `{"base", "size"}`, in the order `/memory` has them. |

Numbers are JSON integers. The `ram` layout splits at 4 GiB as a guess, since ABL gets it from firmware. Values in `bootargs`
stand in for firmware's, and `kaslr-seed` is fresh each run. No `rng-seed` is added.

## Reserved regions

```sh
python3 phone/no_map.py phone/fixtures/sdm845-oneplus-fajita.dtb
```

Lists every `no-map` region and the 16 KiB trap windows QEMU needs under HVF. Regions that share a 16 KiB page merge into one
window. The framebuffer's region is left out of the windows, because scanout has to stay real RAM. A window can include RAM
beside a region, which the listing shows; a kernel using it would trip a trap that isn't a bug. `regions`, `windows` and
`scanout` can be imported.

## The stub

```sh
phone/stub/build.sh    # target/phone-stub.Image
```

It takes no input: fill the framebuffer at `0x9d400000`, draw one line of hex, wait 10 seconds, and issue PSCI `SYSTEM_RESET`
with `smc`. The image contains no `hvc`. It runs at EL1 with the MMU off, from any 4 KiB-aligned address.

| Screen | Line | Means |
|---|---|---|
| Teal | `CurrentEL MIDR MPIDR CTR` | Running. `CurrentEL` `04` is EL1. |
| Red | `ESR ELR FAR` | An exception. Resets after 10 seconds. |
| Magenta | PSCI's return value | Reset came back. It holds: use the keys. |

It doesn't read the display controller. The notes disagree on whether that's safe, and a read with a clock off could hang the
phone. Read `0x0ae71030` from a running Linux in Phase 3 instead, if that system's clocks are known to be on.

## First contact

Steps come from the proposal in `results/oneplus-6t/reports/`. Its exit criteria decide when to move on.

### Phase 3: read the phone, with no dross code

1. Verify the variant. Refuse a T-Mobile unit.
2. Unlock. Put both slots on OxygenOS 11.1.2.2. Record the exact firmware build.
3. Back up `persist`, `modemst1`, `modemst2` and the stock images. Hash them and keep them off the phone.
4. Show the reset key combination and EDL entry once each. The notes disagree on the keys, so test them on stock.
5. Leave slot a stock: `fastboot erase dtbo_b`, then `fastboot set_active b`. ABL otherwise applies the stock overlay.
6. Boot mainline Linux with `fastboot boot`, using `clk_ignore_unused`. Read `/sys/firmware/fdt`, `dmesg`, `/proc/iomem`, the
   partitions, GIC and SMMU IDs, clock state and `FIFO_IF_DISABLE`. Stay off the forbidden pages: `0x03500000-0x03503fff`,
   `0x03951000-0x03954fff`, `0x00147000` and `0x0014b000`. That list is inferred from Linux's tables, and covered only GCC's
   branch and RCG clocks, so check GDSC and reset registers first.
7. Replace what `abl_sim.py` and the QEMU board assumed with what the phone shows.

### Phase 4: first dross code

Fix a camera on the screen, and keep a person within reach of the keys. Battery reading in Android before and after.

```sh
phone/stub/build.sh
python3 phone/mkboot.py target/phone-stub.img --kernel target/phone-stub.Image \
    --dtb phone/fixtures/sdm845-oneplus-fajita.dtb
python3 phone/abl_sim.py target/phone-stub.img target/phone-stub-loaded
fastboot boot target/phone-stub.img
```

Expect `OKAY`, USB dropping, ABL's orange warning for 5 seconds or more, a teal screen with one line of hex, then a reset 10
seconds later. Keep a photo of each line. The stub should paint and reset in 10 of 10 boots.

| What happens | Likely meaning | Next |
|---|---|---|
| fastboot reports `FAILED` | ABL refused the image | Compare with `abl_sim.py`, and correct it. |
| Disconnects, screen unchanged, no reset | ABL refused it after USB stopped, the stub died, or writes don't reach the panel | Hold the keys. Read the phone's state from Linux before trying again. |
| Teal with the fill or line frozen part way | Panel updates aren't continuous | Add a display kick, and lean on EUD or UART. |
| Red | The line says which instruction faulted | Fix the stub. |
| Teal, no reset | The stub's delay or PSCI hung | Hold the keys. |

The stub shows the boot core only. Phase 4 also wants ID registers from every core, which it doesn't print.

Then: the EUD test through a patched U-Boot, recording the result either way. Then dross with `fbcon`, PRNG entropy and all
CPUs, by direct `fastboot boot` from ABL with no U-Boot in the chain. Then one hour of memory stress with no reset and the
display still updating.

## Rules

From the proposal's "Rules from the first boot". They hold in every phase.

- Never run `fastboot oem lock` with non-stock images. It leaves a RED state that blocks flashing and `fastboot boot`, and
  recovery means EDL.
- Never use T-Mobile or OnePlus 6 files on this phone. Never downgrade boot firmware.
- Never sweep registers, in dross or in debug dumps.
- Never issue `hvc`. It goes to QHEE with unknown effect.
- Never reset the SMMU. Keep SMRs already valid, so the display keeps scanning.
- Never let `ufsd` see a LUN holding `xbl` or `abl`.
- Never end a panic in `SYSTEM_OFF` on this board.
- Don't plug USB into a powered-off phone expecting nothing to happen: ABL's off-mode charging can boot the active slot in
  charger mode.
- Don't leave a hung phone overnight with the screen on. Nothing is managing the battery.
