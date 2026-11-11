# OnePlus 6 Linux inventory probe

Builds a static PID 1 and a FAT image in the initramfs. It uses the supplied
stock Android v1 kernel and device trees. It never opens phone storage for
writing. Factory calibration and selected boot firmware are read by GPT
partition name, alongside the live FDT and Linux logs.

```sh
python3 phone/probe/build.py --out target/phone-probe --stock /path/to/stock/boot.img
```

Use recovery mode: a normal boot on OxygenOS 11 skips the ramdisk. Flash only
the intended unlocked test slot's boot partition, preserving its stock image.
Do not flash bootloader firmware or relock the device.

A separate child starts a 60-second timer before collection. It requests
`reboot(... RESTART2, "bootloader")` even when collection blocks. A kernel
hang can still prevent that request from running. The exported `DROSSPROBE`
USB disk is read-only and contains private device calibration: copy it only
to protected local evidence storage. Copy before the reboot disconnects USB.

`--timeout-test` builds a QEMU-only initramfs that deliberately blocks the
collector and requests reboot after five seconds. This checks the independent
timer, not handset hardware. Evidence: `results/oneplus-6/boot-20261111/`.
