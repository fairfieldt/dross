# Self-contained native RAM qualification

This packet is held for Root's physical RAM qualification. No installation,
boot selection, NVRAM or media command is prepared or performed by this lane.
The old b775 packet is not admitted: pinned m1n1 unconditionally disabled the
primary watchdog before payload preparation. The guarded loader preserves an
already armed T8112 primary watchdog with alarm `1440000000` and control `4`.
It does not feed, rearm, clear, shorten or extend that timer, including its
`wdt_reboot` panic path. An automatic DTB-first payload without that guard is
refused before scanning. Plain empty m1n1 retains its ordinary proxy behavior.
This qualification loader requires an external guard; it is not yet an autonomous
installed-boot watchdog policy.

`prepare_ram_qualification.py` produces four frozen streams with the same b775
kernel and application bundle. `before.bin` returns to the loader proxy before
preparation with phase1; `prepare-fail.bin` exercises the prepare failure return
with phase3; `after.bin` returns only after successful preparation with phase2.
The real `boot.bin` has no injected control. The three control properties are
closed developer test controls, not firmware/RTC success receipts. Each control
must be observed over the wired proxy with the original timer still counting,
then recover installed m1n1. A guard-loader proxy is never installed recovery.

The RAM client executes the pinned `chainload.py` raw-copy path. It supplies a
minimal setup module rather than importing stock `m1n1.setup`, but like stock
setup it clears the primary PMU's panic counter on the installed proxy before
every dispatch, and reads it back as zero. iBoot counts watchdog resets there:
four RAM boots in a row without the clear sent hallow to Recovery Assistant on
2026-11-12. It relocates the live ADT into an owned tail in the same
copy stream: the large destination could otherwise overwrite the old ADT. The
pinned copy stub, preserved firmware blobs and BootArgs revisions remain in use.
It forces display-enabled boot arguments to avoid the early-debug proxy branch.
After all upload, ADT and stub work, it validates the forward-copy layout, arms
and reads back the unchanged external60s timer, then sends exactly `P_VECTOR`.
There is no reload wait/NOP or legacy call fallback after arming, and no retry.
No bundled seed, epoch or offset is substituted for fresh target inputs.

## Build and source checks

From the owned repository root, with the reviewed b775 desktop packet already
copied/hash-verified under this checkout's target:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 dross/aarch64/apple/host-setup.py \
  --out dross/target/guard-tools
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover \
  -s dross/aarch64/apple -p test_ram_guard.py -v
PYTHONDONTWRITEBYTECODE=1 python3 dross/aarch64/apple/prepare_ram_qualification.py \
  --tools dross/target/guard-tools --desktop dross/target/guard-input-desktop \
  --out dross/target/guard-packet
PYTHONDONTWRITEBYTECODE=1 python3 dross/aarch64/apple/check_payload_loader.py \
  --tools dross/target/guard-tools --package dross/target/guard-packet \
  --work target/guard-scanner --evidence /NEW/results/guard-scanner
```

The source tests compile and execute the actual patched pinned `wdt.c` and
`payload_run` with injected MMIO/preparation boundaries, including no writes to
an existing guard, natural counter progress, unguarded refusal, all three
controls, real failure-return handling and successful automatic handoff. The
pinned scanner/gzip/initrd code also executes on the actual complete packet.
Controller tests reject a cleared/changed timer, counter rewind, missing phase
and incomplete installed recovery. None executes Apple firmware or opens a port.

The raw linker’s64MiB Mach-O payload descriptor is not used by this raw-copy
path. The pinned heap starts at BootArgs.top_of_kernel_data, which the raw client
sets beyond the entire image, preserved blobs, relocated ADT and BootArgs.

## Root-only physical command

Use the existing granted hallow controller ticket and verified primary/secondary
port names. `guard-runtime` is the portable checked proxyclient/binary subset;
run it with the already qualified pinned host-tools venv Python. It contains no
venv with machine-dependent shebangs. The driver does not request or change leases.

```sh
gpuq --on hallow run "$TICKET" -- "$PINNED_HOST_PYTHON" -B \
  dross/aarch64/apple/run-standalone-ram.py \
  --packet "$OWN_GUARD_PACKET" --tools "$OWN_GUARD_RUNTIME" \
  --primary "$VERIFIED_PRIMARY" --secondary "$VERIFIED_SECONDARY" \
  --ticket "$TICKET" --out /NEW/results/independent-native-ram
```

The driver runs before/failure/after controls and then actual boot.bin, with no
routine review pause. It records secondary wired bytes, the exact arm receipt,
read-only loader phase/timer samples, both installed-port identities and NOPs.
The initial installed code/probe fingerprints must be distinguishable from the
guarded loader. Recovery requires matching installed code fingerprints and NOP
on both ports, a shared recovered base, at least55s since arm, and a90s deadline.
An ASLR base change across resets is recorded, not mistaken for a different
installed image. Neither fingerprint is a full firmware signature/attestation.

A source-tested or timer-recovered run is not kernel/app/RTC acceptance. The
receipt always leaves `native_boot_accepted=false`; Root must interpret actual
wired progress and any other independently authorized physical observations.
A boot.bin fallback to the guarded proxy is reported as a failed automatic
handoff after safe installed recovery. Missing control phase proof fails the
qualification even if a reset occurred. No private host-key provisioning or
physical SMC/PMIC clock accuracy is claimed. Keep macOS/Recovery and the installed
bootstrap unchanged until the separate installation/rollback gates are met.
