# Private compositor lifecycle

`oscar-windowd-gpu` accepts an optional bootstrap handle named `power`.
The existing lifetime `control` channel keeps its existing meaning. No power
handle means the existing path: render client damage and restore firmware
scanout when the window server exits. Application OSCR messages do not carry
these commands.

With `power`, the native event loop retains the same `Server`, client
connections, shared window surfaces, input/launcher state and terminal peers.
It continues bounded CPU-side client processing while display output is
paused. This does not freeze application processes.

Pause completes the renderer's finite GPU fence and waits for the display
driver's acknowledged firmware restore. Only then are Vulkan resources and the
lease mapping discarded. A failed fence or uncertain restore retains their
backing and suppresses further rendering. Retrying a timed-out release waits
for the original acknowledgement, without queuing a stale reply ahead of the
next display acquisition.

Resume constructs a fresh Vulkan renderer, acquires a new lease on the retained
display endpoint, imports its new staging mapping, and paints the entire
retained scene even if no new damage exists. Success is acknowledged only
after the new GPU frame and physical presentation complete. It does not reset
the window server, reconnect clients or start a new terminal session.

Requests are exactly 16 bytes, little-endian:

| Offset | Field |
| --- | --- |
| 0 | `DWP1` |
| 4 | `u32` operation: 1 pause, 2 resume |
| 8 | nonzero `u64` sequence |

Replies are exactly 32 bytes, without capabilities:

| Offset | Field |
| --- | --- |
| 0 | `DWA1` |
| 4 | echoed `u32` operation |
| 8 | echoed `u64` sequence |
| 16 | `i32` status, zero on success |
| 20 | `u32` state: 0 running, 1 paused, 2 uncertain |
| 24 | `u64` renderer generation, initially 1 |

Only one request should be outstanding. Sequences increase. An exact repeat
of the most recent request replays its cached reply without hardware work; a
changed request under the same sequence is rejected. Older sequences are
rejected. Retrying a failed phase uses a new sequence. Pause while already
paused and resume while already running are no-ops. Each completed transition
from paused to running increments the renderer generation.

An uncertain state rejects resume. An explicit pause retry can finish an
outstanding restore and reach paused. An uncertain acquisition cannot safely
be retried because its ownership/reply is unknown. GPU completion failure also
requires recovery by the trusted driver owner. Closing the private channel
preserves the current state; it does not silently reacquire output. Closing
the existing lifetime channel still ends the server and attempts a safe
restore.

`oscar-windowpowercheck` is a bounded private fixture. It receives the same
display/scanout/geometry, graphics environment, and `windowd-gpu` image handles
as `oscar-scanoutcheck`. It keeps two actual client channels/shared surfaces
alive across two pause/resume cycles, checks client acknowledgements and input
while paused, replays commands, and requires final firmware restoration. It
does not request an engine cycle or platform sleep.

Host checks:

```
cd dross/desktop
cargo test -p oscar-desktop-gpu --test power -p oscar-desktop-native --lib \
  --target-dir ../../target/deck-window-power
```

Boot 63 accepted the frozen compositor and fixture on the Deck: two pause
acknowledgements, resume generations 2 and 3, exact duplicate replay without
new transitions, the same client connections, and final firmware restore.
The fixture exited zero at 32.333 s. Evidence is
`results/deck-20261104/boot63/native-checkpoint-log.txt` (lines 463–489).
This fixture checks window clients; a live shell/PTY session needs a separate
coordinator acceptance check.

The fake hardware checks execute actual `Server`/terminal code and compare the
repainted pixels. They cover request replay, stale requests, uncertain fences,
restore failures and release timeouts.
This is a compositor coordination piece; it does not establish DCN/DMUB/eDP
recovery, device suspend, a session freezer, or a working platform S3 path.
