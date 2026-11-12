# Post-deny muted ADMAC review model

Native activation is closed. This standalone no_std library is not linked to
init, PMGR, kernel, audio apps or a native entry point. `native_activation()`
unconditionally rejects. It grants no authority. Do not implement ModelIo with
volatile accesses in an audio client: PMGR must remain the sole writer.

Base: bf76724b0747acb8ef31aaa393d365e46b447819, which contains feaf. Root's
reported native52 SID2-deny acceptance is a prerequisite, not new evidence here.
The supplied `results/apple-m2/20261110-preflight/audio/admac-muted-next` and
`audio/deny-native-2/acceptance.json` were absent from this machine's primary
checkout and Root worktree when inspected. No remote/hardware action was taken.
The model uses the existing source-derived deny fixture and audit, not a
fabricated hardware acceptance record.

## Smallest next stage

Existing kernel `audio_transport_inventory.rs` pins legacy067c topology and
ADMAC24/SID2. Existing transport-ro owns twenty RO Memory pages with no FIFO
ports. It skips ADMAC when power is off; this does not qualify wake. Existing
PMGR's Audio authority permits I2C1/I2C3 and GPIO observation only. Its public
EnsureOn wire has no kernel-deny guard, boot/deny epoch or source binding. Adding
ADMAC to that enum would permit an unguarded wake: this proposal deliberately
leaves that wire, inventory, nine-node profile and native service unchanged.

The deny preimage already requires the parents active. Visit SIO_BUSIF1b0,
SIO1b8, SPI_P208, AUDIO_P218, then SIO_ADMA2a8. Refuse any changed parent rather
than introducing parent recovery. The only symbolic store requests SIO_ADMA
state15, disables autogating, avoids W1C history bits8/9 and preserves other
controls. At most4096 polls and10ms bound the transition inside100ms total.
No rollback or off/reset exists. Every failure is one-shot retained failure,
including ambiguous stores and transport loss; keep all pages/domains/roots in
their owners' custody until reboot or a separately reviewed recovery.

PostDeny requires the accepted off leaf; Waking permits its bounded transition;
PoweredReadOnly requires active leaf. All other53 raw words must equal the
accepted post-deny image, including AP88 output-low, error mask0, SID2TCR0,
TTBR2zero and enable4. Each fresh guard is bound to boot, deny epoch, private
PMGR session and exact kernel/PMGR source digests, with increasing sequence and
capture times within the current call and finite local deadline. All parent
checks and ADMAC reads have pre/post guards. No store follows an observed
closure. Two SRAM size reads94/98 are the complete first diagnostic plan.
Sizes and phase names prove neither idle DMA nor drain nor fault visibility.

## Required authority and native integration before activation

Root must review a new fixed shared-PMGR profile that validates these exact
legacy dependencies before mapping/publication. No second raw PMGR writer.
Init must admit one private trusted native audio-owner connection and one
private kernel-DART-owner guard connection, with no Directory registration,
application forwarding or transferable reply authority. Channel possession
comes from this init route; a public bool or caller-supplied Binding is not
hardware authentication. The model constructors do not claim otherwise.

The kernel DART owner keeps its existing deny resource and all uncertain
translation roots. Add a separate post-deny fresh guarded-observation operation:
it must reread actual DART/AP88/power words, not return cached Snapshot, and
check DenyRetained/current epoch/error before and after. Do not reuse the old
deny validator after wake; its ADMAC-off precondition is then false. A retained
kernel Snapshot remains useful diagnostics only. Bind the new transaction to
exact boot/epoch/owner session/source and a single absolute deadline; reject
wrong owner, handles, replay, stale/late/invalid responses and disconnected
owners. PMGR serializes the operation, validates guards at its actual store
boundary, and permanently closes admission on any observed closure. Kernel,
PMGR and pinctrl retention must exclude concurrent reset/gating/High during
this operation. Separate owners cannot supply atomicity through timestamps;
Root must review the concrete serialization/retention protocol before native
activation. The model's fresh_guard contract is not its implementation.

The trusted native owner baseline does not require adversarial Rust constructor
or timestamp attestation. It does require real owner routing and fresh hardware
guards. Native clients and public app APIs gain no High, codec, I2C, MCA, NCO,
ADMAC queue/start/map/reclaim authority from this stage. No shared PMGR endpoint
should forward arbitrary register operands. No change to the Asahi I/V,
1850mB gain or ordering contract, or independent cutoff requirement is proposed.
Silence and zero data are not safety evidence.

## Sources and verification

- Existing `bootinfo/apple_pmgr.rs`, PMGR engine/service/client/wire and
  `audio_transport_inventory.rs`/transport-ro read guards at the base above.
- [Linux ADMAC067c](https://github.com/AsahiLinux/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/dma/apple-admac.c)
  (use full revision067c5c24cef23d913b67eaaf71ae67e7169a6620): start/stop,
  ring reset, IRQ acknowledgement, descriptor and report ports are operations
  deliberately excluded. SRAM-size reads occur in allocation; importing
  probe/reset or channel-init sequences would add writes beyond this stage.
- [m1n1 ADMAC cf37927d](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/admac.py):
  readout-progress/ring state, size offsets, consuming report ports and sticky
  REPEAT behavior support keeping all queue/FIFO actions out of this stage.
- [m1n1 PMGR cf37927d](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/pmgr.c)
  and the existing shared engine supply force-on masks and retain-on-failure.

Run `cargo test --manifest-path dross/user/apple-pmgr/tools/admac-muted-plan/Cargo.toml
--target-dir target/admac-muted-plan` and `cargo check` with the same manifest
and `--target aarch64-unknown-none`. These are host/model and A64 compile checks,
not physical proof. Tests inject every successful-path operation failure,
expiry and reversed clock, closure at every guard, every bit of all54 raw
words, wrong owner/epoch/source/sequence/time/phase, changed parents, stuck
transition and frozen clock. Native activation is explicitly tested closed.
Root alone integrates, packs, executes and separately qualifies hardware,
watchdog recovery and the new live-owner protocol. No lease/port/USB/camera/
disk/firmware/audio action is part of this proposal.
