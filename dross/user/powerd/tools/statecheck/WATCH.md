# Two-session power observer

`power-watchcheck` receives one restricted Directory view as `services`. It
obtains two fresh `power` connections through the common Client, closes the
Directory view, and uses only Describe, State and Watch. It receives no SMC,
control, device, system, filesystem or suspend authority.

Both sessions must advertise the baseline operations including Watch, accept
additive Describe bits, and independently receive the same two fresh events
with increasing source generations. Whole event equality checks that consuming
one cursor does not consume the other. State must agree with each already
observed generation or advance to a newer valid generation.

One connection then performs a150ms watch while its peer completes Describe
and State. An actual consumed TimedOut reply must leave the first cursor and
session usable; Describe and State succeed again on that same connection.
A real refresh during this short wait is recorded and another bounded attempt
is made. No refresh is suppressed or timeout fabricated. Recorded overlap is
between client calls; it is not a hardware interrupt or kernel acceptance
timestamp.

The observation budget is30seconds after bootstrap, including connections and
all calls. Calls remain within the common1.9second bound. SourceLost,
InvalidSource or Stale terminates as unavailable; malformed or lost transport
fails without reconnect/replay. Exit0 accepts these service delivery checks,
2 is bounded unavailability and3 is bootstrap/transport/validation failure.
Numeric values retain their printed validity mask. No independent calibration,
charger attach/detach, lid event, sleep or physical power saving is established.

`power-watchcheck-cpu` runs this exact reporter with a real Directory and the
adopted powerd, over a fixed-data source. It also checks terminal source loss
and rejects/closes extra bootstrap authority before a Directory call. The
generic Directory may exit normally after its only view closes; the two power
connections remain independent and the power service stays resident. CPU
reset is a fixture boundary, not a raw-owner shutdown proof.

```sh
python3 dross/user/powerd/tools/statecheck/check-watch.py \
  --base dross/target/apple-m2-desktop \
  --power-adoption /absolute/primary/results/power-events/root-adoption.json \
  --work target/apple-m2/power-watch-report \
  --evidence /absolute/primary/results/power-watch-report/qualification
```

The qualifier selects only the new binaries; the older embedded-image CPU
fixture has separate compile-time image inputs. It verifies the base kernel,
init and adopted powerd hashes, builds only the tool and generic Directory,
cross-checks the reporter for RV64/x86 and runs an AArch64 HVF8 guest. Source
hashes, commands and complete guest logs accompany the result. It builds no
kernel or SDK and accesses no hardware.

Root prepares and runs the physical gate. `prepare-watch-native.py` accepts
explicit frozen kernel, radio-owner, power-owner and reporter handoffs, and
composes a separate RAM bundle. Only USB Ethernet and its existing DMA owner,
RAM rootfs/SSH, the sole SMC, Directory, powerd and the observer run. The USB disk
has no block endpoint. The reporter has a power-only Directory view; no private
SMC/control authority is forwarded. The empty GPIO route satisfies the existing
SMC bootstrap without issuing a pin operation, and no radio channel is supplied.
After the reporter exits, init and raw owners remain until the external
watchdog resets. Root must own a granted hallow lease and observe installed
m1n1 before release; this tool does not reserve or touch hallow.
