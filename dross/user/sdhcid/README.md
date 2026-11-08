# SDHCI qualification

This separate workspace contains the bounded single-block PIO core and native
qualification fixtures. The exact O2/SH64G path passed the short physical
save/sync/close/reopen and independent 8192-byte readback checks at source
`027666f13f663c34db48ba975723baf648d1b0d4`; the separate recovery and final
protection receipts are retained in
`results/deck-sd-clock6-20261108/FINAL-SD-QUALIFICATION.md`.
The full `sdhcid` desktop startup and firmware boot from SD remain separate
physical integration gates. USB remains the default data provider.

Run host tests with:

```
cargo test --manifest-path dross/user/sdhcid/Cargo.toml
```

Native binaries require `--features native --target x86_64-unknown-none`, static
relocation and the kernel code model. Set `DROSS_BUILD_SHA` and `DROSS_SOURCE_SHA`
to the exact archived source commit. `sdhci-fs-check` runs the existing native
`sd-file-check` through the real `fsd` service and explicitly unmounts before
stopping the SD controller. The short fixture writes 8192 bytes, syncs, closes
and reopens the file; a separate boot verifies the pattern without rewriting it.
The longer `filetest` suite remains separately selectable for filesystem tests.

Writes default to disabled. Enabling them fixes one initialized card identity
and an explicit block range. The core rejects optional SD cache extensions,
write protection and replacement media. An uncertain command permanently faults
the session; there is no retry or rebind. Healthy shutdown waits for programming
completion, then disables interrupts, clocks and power. A failed session retains
its PCI owner for an independently reviewed reset.

The QEMU fixtures reject physical controllers before mapping MMIO. The separate
O2 fixtures restrict the observed reader/card identity. The production owner
pins GPT/data bounds and the filesystem UUID. Production desktop startup,
firmware boot from the card and undocked acceptance remain required. No source here
authorizes card provisioning, firmware changes or NVMe writes.

The candidate card layout fixes disk/partition GUIDs and both GPT copies. A
2 GiB FAT32 ESP begins at LBA 2048; only data LBAs 4196352 through 124733439
(61,714,989,056 bytes) may be written natively. The O2 server also checks the
filesystem UUID before enabling writes. `deck/sd-card.py plan` is offline;
`prepare` emits reviewed images and a manifest. Provisioning requires the exact
manifest SHA and fresh exact CID/CSD/PCI/capacity, no mounts or holders, and an
exclusive block FD. It cannot select NVMe or accept a caller-supplied disk path.
Physical use remains coordinated under the whole-Deck lease and nested lock.

The inherited200MHz OPE clock guard accepts phase0 and the exact residual
phase9 left by Linux's warm-reboot fix; DLL selection and every other phase
remain rejected. This changes no vendor register. Primary source and the
observed before-reset registers are retained in
`results/deck-sd-clock-20261108/CLOCK-REVIEW.md`.

`sdhci-qemu-server` is a separate emulator-only block service for testing the
production Unix `/data` mount and native file-service namespace against a larger
prepared image. It accepts only QEMU's `1b36:0007` at `00:04.0` (encoded BDF
`0x0020`) and the supplied exact image capacity. It never widens the physical
O2 owner's policy. The normal production image does not contain this binary.
