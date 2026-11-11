# Read-only power acceptance client

This standalone native fixture receives exactly one `status` channel, verifies
its actual kernel type/rights and sends only OPWR Describe and State requests.
It receives no SMC, control, device, reset or system capability. Unexpected reply
attachments are owned and closed on rejection. A reply timeout fails the client;
it does not retry against a potentially queued old reply.

The client checks exact frames, correlation, field masks, canonical invalid
fields, units and oldest-read freshness. Repeated generations cannot count
twice or change behind the client. It waits at most 25 seconds for two distinct
increasing usable generations. Exit 0 is that gate passing, 2 is bounded
unavailability and 3 is bootstrap/transport/validation failure. Unavailable
fields stay absent; no fallback measurements are created.

The three host tests and `power-statecheck-cpu` cover parsing and actual native
process/channel use. The CPU fixture starts the qualified powerd executable
with a fixed-data test peer, then the actual client with only its status
connection. A separate real extra capability in a Describe reply must close and
fail acceptance. Fixed test data is not M2 battery acceptance.

Build from the repository's `dross/` directory, using an isolated target:

```
cargo test --locked --offline \
  --manifest-path user/powerd/tools/statecheck/Cargo.toml --lib \
  --target-dir ../target/apple-m2/power-native/cargo
cargo build --locked --offline \
  --manifest-path user/powerd/tools/statecheck/Cargo.toml \
  --target-dir ../target/apple-m2/power-native/cargo \
  --release --target aarch64-unknown-none --features native --bin power-statecheck
python3 rv64/module.py \
  ../target/apple-m2/power-native/cargo/aarch64-unknown-none/release/power-statecheck \
  ../target/apple-m2/power-native/artifacts/power-statecheck
```

`prepare-native.py` verifies the existing J413 base manifest, all 15 frozen
power/SMC source hashes, adopted owner ELF identities and 13.5 MTP firmware. It
composes a separate RAM bundle with a read-only USB mount, one SMC owner, one
private SMC-state channel to powerd, and a separate status-only client. It
includes no GPU service or accelerated apps. The frozen production sources,
parent manifests, qualified owners, SDK and baseline images are unchanged.
Its required `--work`, `--out`, `--power-evidence` and `--base-conf` paths keep
generated inputs and historical qualification references explicit. `--out` is a
new persistent directory under results; existing evidence is never overwritten.

Read `gpuq rules`, request/wait for your own hallow lease, and run all hardware
commands through that lease. `capture-native.py --ticket ID --inputs PATH
--out NEW_RESULTS_DIRECTORY` uses the established
run.py/probe.py runtime-0 recovery path, the verified serial port and the
already-armed 60-second watchdog. It captures network logs and the screen,
retaining custody until installed m1n1 is actually observed. It does not request
physical sleep, change charging or issue raw SMC/PMGR requests. The normal boot
and recovery mechanisms remain those of the qualified J413 baseline.
The capture output directory must be new. Its development SSH credentials come
from the current user's `.config/dross/apple-m2-20261110/aarch64` directory;
their contents are never read by the wrapper. The recorded first hardware round
used the earlier fixed-path wrappers; `wrapper-revision-2.json` records the
later path-only source change and host syntax/help checks. The native client
ELF and actual first-round hardware results are unchanged.

Actual acceptance is recorded in
`results/apple-m2/20261110-preflight/power-native-1/`: two real sampled generations,
all 11 fields valid, bounded sample windows/freshness, client exit 0, three
successful USB/Ethernet SSH captures, and installed m1n1 recovery. This establishes
reply/type/validity/generation/freshness behavior using the qualified owner's
metadata checks. It does not establish independent measurement accuracy, macOS
comparison, charger attach/detach behavior, power savings or system sleep.
