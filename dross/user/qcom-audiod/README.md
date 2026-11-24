# SDM845 muted playback qualification

`qcom-audiod` owns the GLINK channel, APR GET_STATE, AFE/ASM/ADM command
ordering and PCM upload. In the finite qualification image it registers
`audio` using the shared version 2 provider and mixer. The separate
`qcom-audio-check` sends a test clip through the same `audio-view` client
used by Oscar applications. Its view has no capture or device grants.
The owner collects one five-second clip per boot and runs it with the
physical amplifier in reset. Normal phone images have no new provider.

The [owner codec sequencing](../../../driver/qcom-audio/src/codec.rs)
uses the MAX98927 muted setup and 10 ms power-up settle, or the TFA9894
rev 0x1a94 bypass setup and clock check. APR RUN acknowledgment precedes
enable. Rendered EOS or a playback error invokes codec shutdown and the
independent reset. The VM uses a modeled I2C bus and independent expiry.

## Kernel custody

- PAS1, the reserved ADSP image, SMEM Lock3 and host 0/2, and masked
  LPASS GIC 188/190/194 stay under the original ADSP lifecycle. The FIFO
  calls expose only the parser-validated GLINK items 478–480 and fixed
  doorbell bit 8. SMP2P bit 10 stays under kernel health checks.
- Only the same live process with the writable `AdspRunning` can use the
  FIFO or write PCM. No transferable running handle, physical address,
  DMA selector, arbitrary GLINK channel, or capture APR command is
  accepted. The PCM pages are private Normal-NC, copied and frozen before
  the first TX, bounded to −18 dBFS on both models, and mapped read-only to SID 0x1821 at
  `0x1_10000000` as seen by the ADSP.
- `phone-console-domain` holds the UFS power lease and translated UFS bank.
  The qualification graph supplies it no controller MMIO. `qcom-audiod` has
  its own ADSP power lease and running session. When creating the separate
  PCM bank, the kernel holds the storage domain owner and its power lease,
  checks that writable UFS HCI memory has never been issued, and verifies
  the stopped controller and translation registers through stream publication.
  Older bundles in which the same process holds both domains use their original
  storage-lease check.
- Only the kernel drives GPIO69, low on MAX98927 and high on TFA9894.
  It verifies reset before forwarding APR/PCM, and verifies it again on
  finish or the retained-state report. The muted owner cannot release
  reset, drive the I2S pads, or enable capture or amplifier feedback.
  GENI SE4, GIC 637, codec I2C and active amplifier sequencing remain
  with the existing audible diagnostic. No SPMI, shared wrapper-write,
  microphone bias, SLIMbus or capture grant is issued to the muted owner.
- PAS, SMEM and the SMMU bank remain pinned when playback finishes or
  the owner dies. A later owner reports retained state before touching
  hardware. A rendered EOS and close acknowledgements are insufficient
  to release secure firmware or reclaim the DMA bank. The historical
  `adsptonecheck` and other supported diagnostics keep their existing
  ABI. Slot 155 (unused standalone TFA9894 identity probe) is reserved.

## Reproduce host and VM checks

From the repository root:

```sh
cargo test --locked --manifest-path driver/Cargo.toml -p qcom-audio --target-dir target/g3-driver
cargo test --offline --locked --manifest-path driver/adreno630/Cargo.toml --test smmu -- --test-threads=1
cargo test --locked --manifest-path dross/Cargo.toml -p dross-abi --target-dir target/g3-abi
python3 dross/user/qcom-audiod/test-vm.py --work target/g3-vm
```

The VM uses two real provider processes, the real broker, and one
unchanged playback client across their runs. The first provider exits and
the client reconnects through its original view, then queues a distinct
clip. Each provider checks the frame count and sample peak it received.
The simulated ADSP checks foreign channels, acknowledgment order, PCM
addresses, timeout teardown and a core that refuses readiness. Both codec
models cover RUN-before-enable, NACK, and reset expiry with enable still
latched and no owner call. The guest also runs denial cases on the real
AArch64 syscall dispatcher. QEMU virt has no physical PAS, LPASS, SMMU
or GPIO69.

## Phone qualification

Use a clean integrated checkout containing the G3 commit. Use a fresh image directory
for each normal and owner-loss run. The stock tree and firmware paths below
are relative to the primary checkout's `results` directory.

| Target | Serial | Stock DTB | Mainline DTB | Firmware directory |
| --- | --- | --- | --- | --- |
| OnePlus 6 · enchilada · MAX98927 | `3563e30d` | `oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb` | `oneplus-6/port-20261111/wifi/rfsa-inputs/mainline-input.dtb` | `oneplus-6/port-20261111/audio/adsp-start-inputs-takeover-1` |
| OnePlus 6T · fajita · TFA9894 | `26f89353` | `oneplus-6t/firmware/extracted/11.1.2.2/boot/appended-01.dtb` | `oneplus-6t/port-20261112/inputs/mainline-fajita-v6.12.dtb` | `oneplus-6t/port-20261112/wifi-inputs/image` |

On the 6T, use the active-slot check below to select the matching firmware and stock DTB. Set `STOCK`, `MAINLINE`, `FIRMWARE`, `BOARD`, and `SERIAL` for the selected inputs.
Set `OUT` to a new directory under `target/` and `EVIDENCE` to a new
directory under primary `results/`. Run each row with and without
`--owner-loss`. Preserve `build.json`, `build.log` and `input.conf` and
the independent console, scope and return observations. Rebuild images
from source as needed. Use the model's gpuq lease for the handset commands.

```sh
python3 dross/user/qcom-audiod/build-check.py \
  --stock-dtb "$STOCK" --mainline-dtb "$MAINLINE" --firmware "$FIRMWARE" --out "$OUT"
mkdir -p "$EVIDENCE"
if [ "$BOARD" = fajita ]; then
  python3 dross/phone/ssh6.py --wait 5 "$SERIAL" \
    "$HOME/.config/dross/oneplus-6t/phone-client" 'reboot bootloader'
else
  python3 dross/phone/usb_console.py --serial "$SERIAL" --fastboot
fi
# After the same serial enters fastboot, capture the trial console.
python3 dross/phone/usb_console.py --serial "$SERIAL" --wait 120 --read 35 --rejoin 0 \
  --out "$EVIDENCE/console.log" &
CONSOLE_PID=$!
python3 dross/phone/run.py -s "$SERIAL" boot "$OUT/dross-$BOARD.img" > "$EVIDENCE/boot.log" 2>&1
wait "$CONSOLE_PID"
```

Both images RAM-boot. The commands above start from installed Dross. The 6T’s shell restart gives init time to stop powerd before handing control to the bootloader. Record
its normal USB console and confirm direct USB SSH on the same serial after the
probe returns. On a test phone with Android and a dedicated camera, use
`record_boot.py` for the boot and confirm ADB returns authorized. Check these
results on both models:

1. **Normal.** See 240,000 broker-supplied PCM frames, the read-only/transfer authority refusals, the admitted
   amplifier and GPIO69 reset readback, the 50 PCM writes, rendered EOS,
   and successful APR teardown. Require the SID 0x1821 local FSR to show
   no fault when the owner ends. Observe GPIO69 at the amplifier on a
   scope and verify absence of the 1 kHz test tone on the speaker output.
2. **Owner loss.** Require exit 23 immediately after the first WRITE_DONE,
   with the DSP stream still open. Require the next instance to verify
   mute and report retained state (exit 2) without another PAS1 init/reset
   or SMMU attach. Observe the same physical reset level through the death
   and restart. Observe the normal reboot and verify return to the installed OS.
3. **Capture off.** Require no AFE TX 0x1007, ASM capture, TX feedback,
   SLIMbus, WCD/WDSP, mic-bias or capture endpoint. Preserve protocol and
   grant evidence. Where the existing read-only Enchilada off-check is
   instrumented, also record GPIO64 or its 20 WCD off-state reads as
   documented in [the wake bring-up](../../phone/plans/wake-word-bringup.md).

The existing audible diagnostic remains the compatibility reference.
Physical codec sequencing needs an SE4 adapter with the same register
fence, an independently timed GPIO69 release/reset handoff, and a
measured worst-case shutdown on both devices. The simulated cutoff
deadline is not a physical limit or a proposed production timeout.
Continuous normal-image playback also needs safe DMA retirement or
retention across client writes and owner replacement. The normal phone
graph stays on its existing configuration until those gates are met.

### OnePlus 6T with different firmware in the two slots

On A6013 serial `26f89353`, the installed slot selects the bootloader overlay
and the signed Qualcomm firmware. Read the active slot's `image/adsp.mdt`
before choosing the build. The `ufsd-adsp-mdt-check` binary takes only a broker
view of the read-only `block/modem` service and the bootstrap value
`%boot-slot=$qcom-slot`. Its 7,452-byte digest and the UFS provider's
`modem_a` or `modem_b` record identify the firmware.

| Firmware | Signed MDT SHA-256 | Stock SDM845 v2.1 DTB SHA-256 |
| --- | --- | --- |
| 11.1.2.2 | `8073da8bd40e1031fef87bcd0adfb18f26c62472174d2086a516a2dccdffada2` | `2c01abd059d0a53d87f2438345a554c6b3cb7daf1a4d471a92274f5bea48805b` |
| 10.3.12 | `74d4c4bca4c16edeafbe3b5d26214a4458aac4c4f11282088165ec2dea4b5704` | `52d7ff0ac89faad5af73924fe97e09fea609914cbb161ebfbdb7d0bbc2a4f5a2` |

To reproduce the 10.3.12 input from the archived OnePlus OTA on Pinkerton,
run from the repository root. Use the existing physical-console procedure
above for each output. The finite graph waits for the host to open the USB
console before the owner starts. Its private Apps/UFS domain holder performs
no storage I/O.

```sh
assets="$HOME/dev/dross/results/oneplus-6t"
trial="$PWD/target/fajita-q-audio"
mkdir -p "$trial/adsp"
python3 -I "$assets/firmware/tools/payload_extract.py" \
  "$assets"/firmware/downloads/ota-10.3.12-global/*.zip "$trial/ota" --only boot,dtbo,modem
python3 -I "$assets/port-20261112/firmware-diff/split.py" \
  "$trial/ota/boot.img" "$trial/ota/dtbo.img" "$trial/dts"
mcopy -i "$trial/ota/modem.img" '::/image/adsp.*' "$trial/adsp"
for mode in normal owner-loss; do
  set --
  if [ "$mode" = owner-loss ]; then set -- --owner-loss; fi
  python3 dross/user/qcom-audiod/build-check.py \
    --stock-dtb "$trial/dts/appended-01.dtb" \
    --mainline-dtb "$assets/port-20261112/inputs/mainline-fajita-v6.12.dtb" \
    --firmware "$trial/adsp" --out "$trial/$mode" "$@"
  python3 dross/phone/abl_sim.py "$trial/$mode/dross-fajita.img" "$trial/$mode/abl"
done
```

The loader simulation checks image layout. On physical 10.3.12, ABL hands
the kernel stock entry 21 with board cells 8, 0, 18801, 41. PAS admission
requires the Fajita speaker topology, the Q carveouts, and the signed Q MDT.
Mixed-release and mismatched-board refusals happen before the first secure
firmware call. Preserve the USB receipt and confirm the installed system
returns on the same slot after each RAM boot. The GPIO readbacks verify
digital reset state. Continuous electrical and speaker-output measurements
require the probe procedure above.
