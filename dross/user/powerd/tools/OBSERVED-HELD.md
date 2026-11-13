# Observed held qualification

`agx-observed-held` is a separate normal-kernel, actuator-free qualification.
It uses the existing admitted J413 USB, MTP, read-only FSD, Unix, directory broker,
wired network and Dropbear recovery graph to capture `/dev/kmsg`. It does not
extend any four/five-ELF restart allowlist. Its exact source configuration is
`user/init/src/observed-held.conf`; the loader requires an explicit
`--agx-held-observation MANIFEST` before opening devices or invoking gpuq.
Restart/urgent-Low manifests cannot be combined with it. Runtime must be zero.
The existing watchdog service parks with `seconds=0`, without mapping/writing or
feeding the loader's independent60s recovery watchdog.

The bundle contains exactly12 native ELFs: init, unixd, serviced, apple-watchdog,
apple-usbd, apple-smc, apple-mtp, fsd, unix-netd, powerd, serving apple-agxd and
power-terminalcheck, plus the pinned recovery rootfs, MTP firmware, exact config
and boot epoch. Native actors are rebuilt from the immutable source projection;
ELF/load, SDK, compiler dependency and base-data identities are bound in the
manifest. The rootfs's existing Linux recovery programs are pinned data, not
new native actors. FSD remains read-only; kmsg files and SSH host-key conversion
use the existing Unix RAM filesystem.

Init records14 known processes:12 retained live roles, plus successful checked
host-key conversion and initial kmsg reader exits. It records named grants and
retains typed Process authority. Before the first AGX IPC, it checks this finite
inventory and commits an irreversible epoch with retained root resources. This
is a known init-created graph, not a global process census: later SSH descendants
are Unix-domain clients without private terminal or hardware grants. Those
observers continue running after AGX closes admission; no observer is silently
made a reset participant. Missing/duplicate/dead roles, checked-exit failures,
unsupported inventory and stale/late/mismatched proofs refuse. After commitment,
all outcomes retain the epoch and resources. There is no resume, retry, reclaim,
ordinary graphics drain, firmware-stop claim or SMC actuator endpoint.

The unchanged serving AGX owner polls its private endpoint before firmware/Broker
progress. Its acknowledgement means admission sealed and custody retained. The
fixed client waits5s outside its sole original2s request. A timely matching seal
allows only `ResetHeld`. The SMC owner receives GPIO/state routes only: no
`restart`, `smc-restart` or `sealed-smc-restart` channel exists in this graph.
Normal kernel panic/System exit fallbacks remain normal; a recovery/reset alone
is therefore not held acceptance, reset causality or DMA cessation evidence.

`capture-network.py` reuses the existing8s bounded gzip kmsg transport at the
existing12/24/36/48s observation offsets. It requires at least one complete
selected-file capture with ordered fixed-epoch init commitment, validated AGX
acknowledgement and requester ResetHeld receipts. It retains raw streams,
transport integrity and decoded bytes. Missing/deferred/overwritten diagnostics
fail observed-held acceptance; complete file transport does not imply lossless
kernel logging or authenticated hardware evidence. No new logger, console
protocol or persistent RAM marker is introduced.

CPU checks use the exact configuration and actual init, Unixd, directory broker,
powerd, requester, kmsg and AGX Endpoint/Broker code. Hardware grants/owners are
explicit Notify/Channel/idle-backend substitutions; Linux setup/SSH are inert
stubs in a CPU-only archive. These guests cannot satisfy physical data hashes.
The native packet separately builds actual hardware services. Neither CPU
fixtures nor captured custody receipts prove firmware stop, DMA stop ordering,
runtime reclamation, desktop shutdown, sleep or global reset-domain coverage.

Build without hardware:

```
python3 aarch64/apple/build-observed-held.py --source-commit COMMIT \
  --work ../target/observed-native --evidence PRIMARY_RESULTS \
  --data ../target/owned-base-data --netstack-upstream ../target/owned-upstream
python3 user/powerd/tools/check-observed-held.py --source-commit COMMIT \
  --work ../target/observed-cpu --evidence PRIMARY_CPU_RESULTS \
  --rootfs ../target/owned-base-data/rootfs.tar
python3 aarch64/apple/test-held-observation.py
```

The builder takes only manually verified task-owned data/upstream copies. It
never fetches or reads another checkout's target directory. Root alone admits
and activates a source-matched physical packet. Source/CPU evidence is archived
under `results/apple-m2/20261110-preflight/power-terminal-retained-next/agx-observed-held-next/`.

Native80 exposed a custody bug in the first implementation: it tried to duplicate
all root bootstrap slots. The real unopened SIO descriptor Channel is
READ|WAIT|TRANSFER, and the cold-deny Resource is READ|WRITE|TRANSFER; neither
permits DUPLICATE. The original all-rights CPU stand-ins missed this refusal.
The corrected path reserves and validates bounded metadata for every named slot
before any move, then irreversibly commits and moves the complete original
Bootstrap into retained custody. Names, values, exact rights, original slots and
unopened descriptor queues survive; no duplication right is required or added.
After the first move, every result parks the retained epoch. No resource is
skipped because it lacks DUPLICATE. The regression uses the exact outer rights,
a queued unopened SIO Channel and a labelled ordinary Notify stand-in for the
cold-deny Resource kind; it cannot issue hardware commands.
