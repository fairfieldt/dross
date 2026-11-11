# AP88 already-low checker

This standalone native program uses the reviewed cutoff ABI. It verifies the
exact low-only Resource, claims its one-use epoch on CPU0, rejects a bad epoch
without poisoning it, arms the fixed 100 ms check, then records kernel expiry,
GPIO/PMGR readbacks and close completion. It calls no high, codec, PCM or DMA
operation. Action-start/readback timestamps bracket the kernel checked I/O;
they are not an electrical edge or a physical speaker-mute measurement.

For a root-controlled J413 composition after source review:

```text
native-check apple-audio-cutoff-low-check 0 @hardware/apple-audio-cutoff-low-check=descriptor %cpu=0
```

Include the executable module and a coherently built kernel/init with the
reviewed integration. No new init source or Linux ABI change is needed. The
program receives only the descriptor; it closes an automatically supplied
`pci` endpoint before claiming, if init supplies one. Do not give it I2C,
physical/DMA, writable pinctrl or PMGR authority.

Use the normal non-fixture kernel for hallow. Before the physical check, root
must preserve the existing no-output state, verify AP88 is already low and
GPIO forced-active, and keep the exact trusted AP166/PMGR owners retaining
GPIO without off/reset/automatic gating. The whole-page owners remain TCB.
The checker changes no power or pin mode. Kernel uncertainty retains backing
and prevents further checks. Follow root's bounded boot/watchdog/recovery
composition; this tool never controls hallow or recovery from the host.

The `claimed`, `arm`, `expired`, `receipt` and `closed` records include the
kernel epoch, fixed deadline, callback/lock/action/readback times, raw words,
store counts and Gate metrics. A successful readback is only latch evidence.
Do not derive a 250 ms protection or native high profile from it. Masked kernel
teardown/lock bounds and actual codec SDZ behavior still need separate work.

`check-cpu.py` builds this client against the committed reviewed ABI/RT and
runs only its low sequence in the existing QEMU RAM fixture. Unused RAM-only
test capabilities are closed before claim; no protected/high fixture entry
is called. The helper requires explicit new work and persistent evidence
paths and checks that the reviewed integration files remain exact:

```sh
python3 dross/user/apple-audio/tools/cutoff-low-check/check-cpu.py \
  --repo /path/to/this-checkout \
  --integration-handoff /path/to/cutoff-integration-2/handoff.json \
  --work target/apple-m2/audio-cutoff/low-checker-cpu-N \
  --evidence /path/to/primary/results/apple-m2/low-checker-cpu-N
```

The helper uses a separate Cargo target, no downloads or physical devices.
Delete its generated work after consumption; preserve the evidence logs.
