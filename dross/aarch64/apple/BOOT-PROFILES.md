# J413 boot profiles

The Apple desktop builder resolves the Oscar graph, then collects exact grant
arguments from its native launch entries. Init still transfers the handles to
processes. The FDT kernel consumes `boot-profiles` before issuing the optional
platform grants and keeps the member out of init's bootstrap.

The first eight bytes are `DRPROF 01 00` (six ASCII bytes and two version bytes).
A one-byte count follows, then that many one-byte records. Records 1, 2, 3 and 4
request the AOP, jack reset, SID2 playback and SID2 deny profiles, respectively.
The writer sorts records. The reader accepts any order, checks J413 and T8112
identity, and rejects duplicates, unknown records, wrong lengths and the pair
of SID2 requests before any of these grants. With no member, the optional
profiles all stay off. A failed SID2 admission leaves that profile off.

The kernel checks the fixed hardware inventory for each selected profile.
The pinned hallow tree omits the AOP devices. Its AOP profile checks the SoC
address mapping and rejects collisions with RAM and described SoC registers
before using the fixed J413 AOP inventory. Jack checks the nub pin controller.
Playback and deny check SIO and audio geometry, and enforce their DART
registration or exclusion rules. The separate AP88 cutoff capsules and
their timer, loss and readback paths apply independently of these requests.

## Compatibility and rollback

- The last legacy baseline for this transition is Forgejo main
  `b3de6ef1b04b2de09688bc2d7e291db24e85c569`. Keep existing installed images
  available as complete kernel, bundle and compatible DTB sets through trial
  boot and rollback. The previous legacy slot remains usable until it is
  replaced by a qualified successor. Rollback selects the complete previous
  slot. Use the typed kernel and bundle together for new desktop builds.
- Older bundles used with a new kernel can still boot core services. On J413
  they get zero AOP, jack, SID2 playback and SID2 deny grants. A bundle relying
  on one of these grants needs either its original kernel or a rebuild with
  the typed member. Non-J413 images require no record.
- New codec qualification images explicitly request jack. Transport, lease,
  model and service images explicitly request playback. Muted ADMAC, ADMAC
  guard, native persistence and the wired urgent LOW/control pair explicitly
  request SID2 deny. Wi-Fi-only diagnostic image recipes retain their existing
  member sets. Replay an existing archived qualification with its original
  kernel, bundle, pinned source checkout and verifier. For a fresh urgent LOW
  run, use the new typed builder and exact source-bound receipts for both arms.
  Its read-only recovery configuration keeps the original file roots from
  `831c2a3b8` and carries the current runner's watchdog notification routes.
  The added powerd process receives only the two notification endpoints, and
  the loader's 60-second watchdog bounds both arms.

## Deferred native qualification

Target hallow, MacBook Air Mac14,2 (J413/T8112), using pinkerton's m1n1 proxy,
the qualified 13.5 firmware and the pinned hallow DTB. Run the matrix with
the integrated Forgejo candidate, with D's cutoff lifecycle change included
if it lands in that candidate. Record `git rev-parse HEAD`, a clean status,
kernel and bundle SHA-256s, DTB SHA-256, the profile bytes and the exact
commands. Put captures in a fresh `results/j413-boot-profiles-native/` tree.
Cold-start each row through installed m1n1. Use the development boot path for
the matrix and leave both installed slots available.

```sh
python3 -B dross/aarch64/apple/host-setup.py
(cd dross && cargo xtask image hallow --out ../target/j413-desktop \
  --quake-data "$QUAKE_DATA" --mic-check 1500)
cp dross/target/hallow-image/desktop/init.conf target/j413-desktop/init.conf
python3 -B dross/netstack3/build-netd.py --arch aarch64
netd=dross/unix/target/aarch64/native/aarch64-unknown-none/release/unix-netd
for mode in codec transport; do
  python3 -B dross/aarch64/apple/build-audio-muted-init.py \
    --base-bundle "$QUALIFIED_AUDIO_BASE_BUNDLE" --netd "$netd" \
    --mode "$mode" --out "target/j413-$mode"
done
python3 -B dross/aarch64/apple/build-urgent-low-qualification.py \
  --source-commit "$(git rev-parse HEAD)" --work target/j413-low \
  --inputs target/j413-low-assets --evidence results/j413-boot-profiles-native/low-build
```

Use the existing audio RAM-root bundle whose rootfs matches the digest in
`build-audio-muted-init.py`. Populate `target/j413-low-assets` with the
recovery rootfs and `tpmtfw-j413.bin` matching the two pinned digests in
`urgent_low_qualification.py`. Record the original source and hashes.
Follow the hallow lease and power-cycle procedure for each boot.
[Apple bring-up instructions](README.md#reserve-and-inspect)

```sh
gpuq rules
gpuq --on hallow request 'J413 boot profile qualification' --est 30 --owner assignment-f
gpuq --on hallow wait "$TICKET"
for mode in desktop codec transport; do
  python3 -B dross/aarch64/apple/capture-network.py --ticket "$TICKET" \
    --inputs "target/j413-$mode" --runtime 90 --smc-session --no-camera \
    --out "results/j413-boot-profiles-native/$mode"
done
for mode in normal-control urgent-window; do
  inputs="target/j413-low/packet/$mode"
  python3 -B dross/aarch64/apple/capture-network.py --ticket "$TICKET" \
    --inputs "$inputs" --runtime 0 --no-camera \
    --urgent-low-qualification "$inputs/qualification.json" \
    --urgent-low-elf "$inputs/kernel.elf" \
    --out "results/j413-boot-profiles-native/$mode"
done
gpuq --on hallow release "$TICKET" -r 'J413 profile matrix, recovered to installed m1n1'
```

Pause between rows for cold start and recovery. Keep these observations with
the serial and wired logs.

| Boot | Required observation |
| --- | --- |
| Desktop | `aop=true jack=true sid2=Playback`, all three capsule messages, authorized microphone check and denied control, headphone codec ID/pin readback, and protected speaker renewals while a test app plays. |
| Codec | `aop=false jack=true sid2=Unrequested`, jack capsule only, codec IDs and bounded AP88 low readback after the muted-init window. |
| Silent transport | `aop=false jack=false sid2=Playback`, playback capsule only, zero-ring ADMAC progress and AP88 held low. |
| LOW control and urgent | `aop=false jack=false sid2=Deny`, `AP88 LOW CHECK PASS`, `SIO DENY result` success, fixed SID2 register audit and wired recovery. Save the urgent timer receipt and classify it against the exact ELF. |

For loss, cold-boot the desktop twice with the same typed image under the
capture runner. In each run start a low-volume reference stream on the wired
test session and wait for `unmuted=true` with model-gated renewals. From the
existing authenticated hallow root shell, run `/usr/bin/initctl kill
apple-audio` in the first run and `/usr/bin/initctl kill dross-speaker-model`
in the second. Save `/usr/bin/kmsg` before and after. Capture AP88 with the
qualified board probe across each loss, using the register readback and
`audio-lease: cut` receipt where the surviving owner can report it. Correlate
against the last admitted renewal and deadline, record the low edge and
measurement uncertainty, and check that playback resumes only under a fresh
lease. For the audio owner death, also record ADMAC stop/ring drain and SID2
release or retained custody under D's checks. Record recovery to installed
m1n1 after each run. The two loss cases require physical evidence.
