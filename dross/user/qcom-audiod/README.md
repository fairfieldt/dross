# SDM845 muted playback qualification

`qcom-audiod` owns the GLINK channel, APR GET_STATE, AFE/ASM/ADM command
ordering and PCM upload. `qcom-audio-check` generates a test clip and sends
one read-only Memory over a private channel. The client has no ADSP grants.
The shared Oscar `audio` client still uses the existing broker protocol.
The muted owner runs only in this qualification image. It runs one clip
per boot and does not register as a production playback provider.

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
cargo test --locked --manifest-path dross/Cargo.toml -p dross-abi --target-dir target/g3-abi
python3 dross/user/qcom-audiod/test-vm.py --work target/g3-vm
```

The VM runs the owner reducer with a simulated LPASS peer, including
foreign channels, ACK order, timeout teardown, a core that refuses
readiness, and the real AArch64 syscall dispatcher with invalid grants.
The QEMU virt board has no PAS, real LPASS, SMMU or GPIO69.

## Deferred phone runs

Use a clean integrated checkout containing the G3 commit. Start one USB
console per run before rebooting the phone, and use a fresh image directory
for each normal and owner-loss run. The stock tree and firmware paths below
are relative to the primary checkout's `results` directory.

| Target | Serial | Stock DTB | Mainline DTB | Firmware directory |
| --- | --- | --- | --- | --- |
| OnePlus 6 · enchilada · MAX98927 | `3563e30d` | `oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb` | `oneplus-6/port-20261111/wifi/rfsa-inputs/mainline-input.dtb` | `oneplus-6/port-20261111/audio/adsp-start-inputs-takeover-1` |
| OnePlus 6T · fajita · TFA9894 | `26f89353` | `oneplus-6t/firmware/extracted/11.1.2.2/boot/appended-01.dtb` | `oneplus-6t/port-20261112/inputs/mainline-fajita-v6.12.dtb` | `oneplus-6t/port-20261112/wifi-inputs/image` |

Set `STOCK`, `MAINLINE`, `FIRMWARE`, `BOARD`, `SERIAL` from the row.
Set `OUT` to a new directory under `target/` and `EVIDENCE` to a new
directory under primary `results/`. Run each row with and without
`--owner-loss`. Preserve `build.json`, `build.log` and `input.conf` and
the independent console, scope and return observations. Rebuild images
from source as needed.

```sh
python3 dross/user/qcom-audiod/build-check.py \
  --stock-dtb "$STOCK" --mainline-dtb "$MAINLINE" --firmware "$FIRMWARE" --out "$OUT"
mkdir -p "$EVIDENCE"
python3 dross/phone/usb_console.py --serial "$SERIAL" --wait 120 --read 35 --rejoin 0 \
  --out "$EVIDENCE/console.log" &
python3 dross/phone/record_boot.py --serial "$SERIAL" --image "$OUT/dross-$BOARD.img" \
  --out "$EVIDENCE/boot" --frames "$OUT/frames" --whole-frame
wait
```

Both images RAM-boot. Confirm ADB returns authorized on the same serial
and retain the boot and console receipts. Check these results on both
models:

1. **Normal.** See the read-only/transfer authority refusals, the admitted
   amplifier and GPIO69 reset readback, the 50 PCM writes, rendered EOS,
   and successful APR teardown. Require the SID 0x1821 local FSR to show
   no fault when the owner ends. Observe GPIO69 at the amplifier on a
   scope and verify absence of the 1 kHz test tone on the speaker output.
2. **Owner loss.** Require exit 23 immediately after the first WRITE_DONE,
   with the DSP stream still open. Require the next instance to verify
   mute and report retained state (exit 2) without another PAS1 init/reset
   or SMMU attach. Observe the same physical reset level through the death
   and restart. Observe the normal reboot and subsequent authorized ADB.
3. **Capture off.** Require no AFE TX 0x1007, ASM capture, TX feedback,
   SLIMbus, WCD/WDSP, mic-bias or capture endpoint. Preserve protocol and
   grant evidence. Where the existing read-only Enchilada off-check is
   instrumented, also record GPIO64 or its 20 WCD off-state reads as
   documented in [the wake bring-up](../../phone/plans/wake-word-bringup.md).

The existing audible diagnostic remains the compatibility reference.
Normal-image adoption requires a qualified userland amplifier codec path
and a bounded independent cutoff while an amplifier is enabled, plus a
production playback provider that can reconnect and either retire DMA or
retain it safely. The fixture proves neither hardware qualification nor
production adoption.
