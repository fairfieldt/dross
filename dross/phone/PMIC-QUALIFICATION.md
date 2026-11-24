# Qualify spmid on OnePlus 6 and 6T

Use the same integrated source for all images. Record the commit, Rust toolchain, DTB and image hashes,
serial, board name, console log and result separately for OnePlus 6 A6003 (`enchilada`) and 6T A6013
(`fajita`). Run the finite probes first. The shell image uses the Dross userdata filesystem, so use a
phone with an existing Dross test disk for that run. Keep the prior complete boot image for rollback.

## Prepare the images

From `dross/`, set `BOARD` to `enchilada` or `fajita` and `SERIAL` to that phone's fastboot serial.
The previous two-board build kept these source inputs on pinkerton. Set `EVIDENCE` to a fresh
results directory for the tested commit. Each output directory and record filename must be fresh.

```sh
INPUTS="$HOME/dev/dross/results/one-graph-phone-restart/voyage-ogpr-branch/inputs"
STOCK="$INPUTS/$BOARD-stock.dtb"
MAINLINE="$INPUTS/$BOARD-mainline.dtb"
for MODE in inventory vibra unattended keys slider irq-quiet irq-keys irq-slider buttonsd-selftest; do
    python3 phone/buttonscheck/build_image.py --stock "$STOCK" --mainline "$MAINLINE" \
      --mode "$MODE" --out "$EVIDENCE/$BOARD-$MODE" --record "$EVIDENCE/$BOARD-$MODE.json"
done
python3 unix/build.py --arch aarch64
python3 phone/shell_image.py --stock "$STOCK" --mainline "$MAINLINE" \
  --board-dir "$INPUTS/$BOARD-board" --out "$EVIDENCE/$BOARD-shell" \
  --record "$EVIDENCE/$BOARD-shell.json"
```

Use the model's gpuq lease for handset commands. On a charging 6T with installed Dross,
enter ABL through the normal shutdown path before a finite test image takes over.
This command uses its direct USB link from the repository root on Pinkerton.

```sh
python3 dross/phone/ssh6.py --wait 5 26f89353 \
  "$HOME/.config/dross/oneplus-6t/phone-client" 'reboot bootloader'
```

The USB SSH session can end as init stops services. Confirm the serial and active slot
in fastboot before loading the RAM image. On the 6T, `reboot bootloader` stopped
`powerd` and restored the watchdog while the phone was charging at about 1.2 A.
After returning to installed Dross, check the charge owner’s log and both current
readings. If a finite test tripped the charger watchdog, the revised owner tries
a watchdog reset, then suspends and resumes charger input once per USB attachment
if the latch persists. The latter recovered the phone on the original connection.
Check for the owner’s reconnect request before asking anyone to move the cable.
[Charger recovery](plans/battery-charging.md)

Run
`python3 phone/run.py -s "$SERIAL" boot "$EVIDENCE/$BOARD-$MODE/dross-$BOARD.img"` for each RAM
boot, changing `MODE` for each run. Capture the checker verdict from the display and verify return to
the installed OS between runs. For an installed Dross phone, verify its normal USB console and direct
USB SSH on the same serial.

## Vibration, buttons and battery

For attended checks on a phone with installed Dross, build the Oscar window
from `dross/` with the same stock tree, mainline tree and board data:

```sh
python3 phone/shell_image.py --stock "$STOCK" --mainline "$MAINLINE" \
  --board-dir "$INPUTS/$BOARD-board" --hardware-check \
  --out "$EVIDENCE/$BOARD-hardware-check" --record "$EVIDENCE/$BOARD-hardware-check.json"
```

RAM-boot it with the same serial-specific runner. The image mounts the
existing filesystem read-only and starts the **Phone hardware check** window.
Tap **Start button check** and press and release each key. Tap **Start slider
check** and move through all three positions. Tap **Vibrate** and confirm
whether you felt the pulse. The owner sends the same input records to the
seat and to this window. Each pulse reports the actuator's stop readback
over the USB log. Use the finite fixtures below for register and interrupt
counts. Restore the installed image with a normal restart.

1. In `inventory`, check the EE 0 arbiter version and APIDs for PON, GPIO5/6 and haptics. Record the PON
   reset registers. In `vibra`, feel three distinct pulses and record `DONE PASS`, with the module enable
   and play registers zero and no busy or short-circuit bits after each pulse.
2. In `unattended`, expect a clean three-second timeout. In `keys` and `slider`, follow the displayed
   prompts and require `buttons: DONE PASS` and unchanged PON reset configuration. In `irq-quiet`,
   require zero PMIC and TLMM edges. In `irq-keys` and `irq-slider`, require the PMIC and TLMM counts
   that match the actual presses and transitions, with zero stray or missed edges. In `buttonsd-selftest`,
   read each press and release and the slider state from its seat records.
3. RAM-boot the shell image. Capture the USB log with
   `python3 phone/usb_console.py --serial "$SERIAL" --out "$EVIDENCE/$BOARD-shell.log"`. Open a focused
   app and verify 20 presses and releases of each key and ten slider moves. In the tray, check capacity,
   voltage and charging status against the powerd log, then unplug and reconnect an external power source
   and observe an updated adapter and charging state. Check that the gauge claims its measured fields only
   when the PMI8998 sample validates.
4. Use `python3 phone/usb_host.py --serial "$SERIAL" --key "$KEY" --out "$EVIDENCE/$BOARD-usb.json" --shell` to open a shell
   with that model's existing client key. Run `initctl restart spmid` and check the clean-handoff/reacquire
   log and resumed button and battery traffic. Run `initctl kill spmid` while idle and verify the
   replacement reports verified cleanup before resuming. With an active bounded vibration request, repeat
   orderly restart and check the motor switches off. Run any forced crash during a pulse first in a finite shell image
   built with the same command and `--probe 180000`, with USB attached and a tested recovery route. If a command remains unconfirmed, expect
   `SPMI state retained until machine reset` and no subsequent successful peripheral requests.
5. Restart each client separately with `initctl restart phone-buttonsd`, `initctl restart powerd`, and
   `initctl restart phone-vibrad`. Check released keys on the old seat epoch, fresh battery queries, and
   haptics off between calls. The owner should keep its run number. To test replacement, run
   `python3 desktop/tools/ship.py --host "$HOST" --key "$KEY" --restart spmid --file "$EVIDENCE/$BOARD-shell/spmid.elf"`
   from the build host. Expect the same clean handoff. An old shipped client must be replaced
   with the matching program from the new image. Roll back by booting the old matched kernel and bundle.

## Bootloader restart without discretionary services

Build two finite, native-only images per board. These configs send `bootloader` to init's normal wait/reboot
route. There is no filesystem, Unix server, broker, powerd or peripheral client in either image.

```sh
mkdir -p "$EVIDENCE/$BOARD-reset-inputs"
RESET="$EVIDENCE/$BOARD-reset-inputs"
printf 'channel reason\nsend reason bootloader\nwait reason 2000\nsleep 3000\nreboot\n' \
  > "$RESET/ownerless.conf"
PYTHONPATH=phone python3 -c 'import spmi; print(spmi.owner_line())' > "$RESET/owner.conf"
cat "$RESET/ownerless.conf" >> "$RESET/owner.conf"
cargo build --offline --locked --release --target aarch64-unknown-none \
  -p qcom-pmic --features native --bin spmid
python3 rv64/module.py target/aarch64-unknown-none/release/spmid "$RESET/spmid.elf"
python3 phone/build_enchilada.py --stock-dtb "$STOCK" --mainline-dtb "$MAINLINE" \
  --probe-watchdog --config "$RESET/owner.conf" --module "spmid=$RESET/spmid.elf" \
  --out "$EVIDENCE/$BOARD-reset-owner"
python3 phone/build_enchilada.py --stock-dtb "$STOCK" --mainline-dtb "$MAINLINE" \
  --probe-watchdog --config "$RESET/ownerless.conf" --out "$EVIDENCE/$BOARD-reset-ownerless"
```

The image builder adds the typed owner request to the DTB only for the wired service. The image's module
list alone does not select ownership. To test the dormant module case, repeat the ownerless build with
`--module "spmid=$RESET/spmid.elf"` and a fresh output directory, then require the ownerless observations.

RAM-boot `dross-$BOARD.img` from each output directory. Observe init's `bootloader` verdict, then ABL
fastboot without a key press. Verify with `python3 phone/run.py -s "$SERIAL" fastboot getvar current-slot`.
The owner case should log `spmid: bootloader PON spare`; the ownerless case should log
`qcom-pmic: bootloader PON spare`. The reason is 2 in bits 7:1 and bit 0 is preserved. Then verify both
`reboot bootloader` from the shell and
`python3 phone/usb_console.py --serial "$SERIAL" --fastboot` from the host, on separate shell boots.
A normal restart should return to the configured normal boot target. Use the existing bootloader selection
and recovery procedure if a finite run times out.
On an installed Dross phone, use `python3 phone/run.py -s "$SERIAL" fastboot reboot` after recording the
bootloader state. Check the installed slot and reconnect over direct USB SSH before starting the next run.

The GIC, actual arbiter table, actuator stop and firmware reset reason require these device runs. QEMU virt
checks the common Arm kernel ABI and supplies neither the SDM845 arbiter nor the PM8998/PMI8998.
