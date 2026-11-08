# Board controller custody

Run the outer holder inside both leases. Keep the legacy guard long; the inner
controller must bound work, request normal STOP and retain failed evidence.

```sh
gpuq --on five run TICKET -- unmatched-board run --name TASK --class normal --seconds 86400 -- \
  python3 rv64/controller-custody.py --out RUN/custody --safe-state RUN/live/STATE.json -- \
  python3 CONTROLLER.py TICKET
```

A zero controller exit releases only when its fresh state names that exact PID,
sets `phase` to `halted`, and proves `release_safe`. Other exits, missing proof,
exceptions and signals keep the holder alive inside `unmatched-board`. This
prevents the controller failure from releasing the legacy lock while the whole
device is unsafe. A SIGKILL to the holder, a signal to the external legacy guard, or an expired
legacy guard cannot be caught by this holder.

For a failed session, retain the lease and inspect the actual device state. A
pinned `--recovery-script` plus `--recovery-sha256` can run once after the child
has exited and the operator creates `OUT/RECOVER`. Recovery output remains in
`OUT/recovery.log`. The holder stays alive afterward.

Release after verified recovery by atomically writing `OUT/RELEASE.json`:

```json
{"release_safe":true,"basis":"stock-bootloader","evidence":"/absolute/proof.json","evidence_sha256":"SHA256"}
```

`normal-halt` is the other accepted basis. The evidence hash is checked; the
operator must verify its meaning. A warm reset is recovery, not proof of normal
DMA/storage teardown. The holder never releases while its controller is alive.

`test-controller-custody.py --guard PATH_TO_UNMATCHED_BOARD --out EVIDENCE` runs
the real legacy utility with its documented isolated host lock namespace. It
injects a controller exception, tests a blocked contender, a signal and invalid
proof, and checks release after explicit proof. It makes no hardware access.
Before a physical run, also verify the holder keeps the default legacy lock
through an injected non-hardware child failure under the actual hardware lease.
