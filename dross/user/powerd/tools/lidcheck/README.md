# Read-only lid query qualification

`power-lidcheck` accepts only a restricted `services` Directory view. It opens
two independent OPWR connections, requires additive LidState4, reads each
current state and verifies a consumed short timeout leaves its endpoint usable.
It reports the returned state without closing the lid or requesting sleep.
Exit0 is success,2 is unavailable,3 is a protocol/authority failure. Every call
is bounded to1.9s; the fixed sequence is bounded to15s. Unexpected bootstrap
handles are closed before a Directory request.

The CPU fixture runs actual Directory, powerd, public Client, and the fixed
SMC lid Service against explicitly synthetic source data. It checks two queued
queries, capture freshness, concurrent battery Describe/State/Watch, exact query
counts, metadata failure, absent capability, corrupt/attached private replies,
retained source loss and a private accepted-send timeout. A300ms public caller
is deliberately abandoned during a400ms synthetic transaction: its timeout
cannot shorten the private1s lifetime, cancel work, cause a replay, or poison
the next independent caller. This is a CPU transport test, not a physical
MSLD/notification/owner-stop/sleep result.

```sh
python3 dross/user/powerd/tools/lidcheck/check.py \
  --base dross/target/apple-m2-desktop \
  --work target/apple-m2/power-lid \
  --evidence <new-primary-results-directory>
```

The qualifier imports hash-checked same-checkout kernel/init, runs existing
checked-RTKit and radio regressions, builds the new A64 owner/service/reporter,
checks shared service/reporter on RV64 and x86, and runs an HVF8 CPU guest.
It builds no kernel or SDK and accesses no hardware. `prepare-native.py`
composes a later RAM-only current-state probe from explicit qualified artifact
records. The parent task owns its physical lease, outer watchdog and cleanup.
The first physical gate is key metadata and the current open-lid reading;
notification delivery and physical close need separate qualification.
