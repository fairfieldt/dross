# Native settings service image check

This extends the native graph and restart sequence in
[`aarch64/test-service-images.py`](../../aarch64/test-service-images.py) to use
the production `oscar-settingsd`, its broker client and the native `initctl`
protocol on x86-64. The RAM-only storage and UDP challenge use the coordinator's
`results/kernel-boundary-hardware-20261123/native-rpc` source fixtures as their
starting point. The image has an empty boot archive and no Unix personality or
physical storage service. Only `ramdiskd` supplies blocks to `fsd`. The network
driver gets the NIC through `pcid`.

Init opens the candidate and its build record through the broker's read-only
`programs` directory. The fixture proves it can read the candidate through that
directory, then checks that open-for-write, rename and mkdir fail. A separate
writer publishes the fixtures to the same RAM filesystem. The image uses fixed
fixture epochs `1000`, `2000` and `3000` for the stale record, the boot image and
the fresh record. The first candidate is the bundled executable with one
trailing byte added. There is also a genuine AArch64 build of the same service.

The settings client sets `clock` to `12` in the first shipped run, checks that
its connection retires on each restart, and reads `12` through each replacement
after reconnecting. It restores `24` in the final shipped run. The window
endpoint is local to the graph so the daemon exposes session settings. The
check exercises the service and client protocol without a graphical session.

## Build in the fixture checkout

From the repository root, with the native SDK prerequisites in
[`toolchain/README.md`](../../toolchain/README.md) installed:

```sh
(
  cd dross
  cargo build --locked --release --target x86_64-unknown-none \
    -p dross -p init -p pcid -p fsd -p ramdiskd -p dross-serviced --features ramdiskd/native
  cargo build --locked --manifest-path desktop/Cargo.toml --release \
    --target x86_64-unknown-none -p oscar-settingsd --features native --bin oscar-settingsd
  cargo build --locked --manifest-path desktop/Cargo.toml --release \
    --target aarch64-unknown-none -p oscar-settingsd --features native --bin oscar-settingsd
  python3 netstack3/build-netd.py
)
python3 dross/toolchain/build.py driver/ethd/Cargo.toml
python3 dross/toolchain/build.py dross/stability/service-images/Cargo.toml
```

For QEMU's e1000, also build `unix-nic` with `cargo build --locked --release
--target x86_64-unknown-none --manifest-path unix/Cargo.toml -p unix-nic` from
`dross/`. Use `qemu` in the stage command. Boot the resulting image from a
disposable EFI filesystem with a q35 machine, Intel IOMMU and user networking.
The observer defaults to loopback for QEMU. The serial log should show `all
checks passed`, `power: filesystem data-end drained`, and `power: disks
finished`, followed by normal VM exit with `-no-reboot`.

## Mac operator handoff

The staging and observer commands run on the build host. The operator supplies
the agreed one-shot EFI boot and the before/after Linux boot IDs. Stage each
attempt to fresh directories. Keep the EFI image in this checkout and the
commands, graph, hashes and logs in the evidence directory.

```sh
fixture=dross/stability/service-images
python3 "$fixture/stage.py" indite --source a711de88b \
  --out target/service-images/indite --evidence "$evidence"
python3 "$fixture/observe.py" listen "$evidence" --seconds "$observation_seconds"
```

For Indite the expected peer is `192.168.0.66`. For Enlight it is
`192.168.0.252`. Both use `192.168.0.212:42667` as the observer. The operator
uses `image`, `sha256`, and `image_id` from `build.json` and starts the agreed
one-shot while the observer is listening. Init reaches its normal `reboot`
sequence even when a check fails. The observer checks image ID, peer, fresh
challenge, run counts, distinct PIDs, client values and the rejection log
records. Choose a listener budget that includes the wait for the slot as well
as the 180-second guest window. The observer writes `physical-receipt.json`
before Linux returns. After the
operator observes the normal return and restores the one-shot boot state, add
its independent evidence to the receipt:

```sh
python3 "$fixture/observe.py" record-return "$evidence" \
  --before "$old_boot_id" --after "$new_boot_id" --operator-log "$return_log"
```
