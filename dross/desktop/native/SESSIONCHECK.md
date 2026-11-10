# Bounded desktop/PTY acceptance

`oscar-sessioncheck` is a native development fixture, included only by the
Deck builder's existing `--check` path. It uses the real unchanged terminal,
session startup, GPU compositor and Linux PTY bridge. No interactive test mode
or user option is added. The session cleanup correction requires both the app
and compositor to exit 0; it still closes the compositor lifetime and joins it
when waiting for the app fails or returns nonzero.

The fixture receives the exclusive Seat peer, forwards its packets to a fresh
session input channel, and adds synthetic input on that same channel. It never
duplicates or steals the desktop's Seat peer. Two private relay endpoints sit
between the normal terminal client and normal PTY bridge; both directions are
forwarded without changing valid byte streams. All unanticipated handles,
input/protocol errors and bounded-queue overflows fail the test.

A harmless Enter probe may repeat every 250ms until the actual GUI terminal
emits its carriage return toward the PTY. That positive input proves the
window exists and is focused; no startup sleep is used. Only then is one
command queued through Seat, with a fresh 128-bit kernel-random nonce:

```sh
printf 'DROSS-PTY-%s-%s\n' 'NONCE' "$((19+23))"
```

The exact expected output line is `DROSS-PTY-NONCE-42`. It is absent from the
command text, so terminal echo, an old nonce, truncation and an uncomputed
arithmetic expression cannot pass. The witness checks every app input byte
against the single queued command and requires that response from the real
PTY. After forwarding it to the terminal, it injects `exit` through Seat and
requires the actual exit bytes and PTY EOF. Unsolicited physical text input
fails this deterministic check; the image makes no manual input request.

EOF closes the real terminal's window. The fixture retains Seat until the
session's checked app/compositor exit, because input EOF would make windowd
fail. The PTY bridge also must exit 0. The GPU window server already waits for
the real scanout Release acknowledgement and logs `windowd firmware restore:
completed` only on success; archive that explicit completion together with
fixture exit 0. This is a real session/PTY/input lifecycle check. It does not
claim an exact pixel comparison of the returned terminal text; the separate
RADV/scanout/window fixtures keep their existing rendering checks.

Interaction has one 30s deadline; child cleanup shares one 10s deadline. The
outer native-check remains 45s. Cleanup requests both peers to stop, attempts
both process waits after any first failure, and retains all remaining handles
if cleanup is uncertain. It never kills an arbitrary process or releases
unknown display backing. Init's check and finite watchdog bound recovery;
the fixture does not infer a reset cause from child or init exit.

`--check` starts a finite 390s watchdog feeder before graphics checks. The
conservative bound is 1.5s startup + four 45s graphics checks + 45s session check
+ 120s Wi-Fi observation = 346.5s, leaving 43.5s. Wi-Fi `--check` has a 120s final
window for an external fresh ONET/SSH proof. Wired checks keep their 5s final
observation. Both reboot afterward. Normal interactive init remains unchanged.

The existing `--wifi-credentials` path is used: one netd/ONET on Wi-Fi .94,
USB HID/Seat with no Ethernet capability, no private Wi-Fi power endpoint,
and private DWFI/EFI packaging. No coordinator or sleep operation is part of
this canonical cold test. Boot113's native LISTEN graph does not substitute
for the new Unix ONET/SSH/desktop acceptance. Boot121 accepted the actual
canonical build with exact bidirectional SSH data and the GPU/window/PTY gates below. Physical system sleep is separate
and remains unaccepted.

CPU checks:

```sh
cd dross/desktop
cargo test --locked -p oscar-desktop-native --lib --target-dir ../../target/deck-sessioncheck-host
cargo build --locked -p oscar-desktop-native --features native --bin oscar-session --bin oscar-sessioncheck --release --target x86_64-unknown-none --target-dir ../../target/deck-sessioncheck-native
cd ../..
python3 -m unittest discover -s dross/deck -p 'test_wifi_build*.py'
```

Boot114 passed cold Wi-Fi ONET/SSH and all four graphics checks, but the new
witness stopped before interaction. It incorrectly retained already-moved
bootstrap attachment IDs and closed them after spawn; slot reuse could close
the returned process capability. The observed PTY bridge wait was BadHandle.
The ownership fix treats successful channel send and spawn as separate MOVE
commits: newly owned attachments are disarmed immediately after send; the
bootstrap owner is disarmed immediately after successful spawn. Failed send
keeps original owners; failed spawn closes only its restored bootstrap. No
stale raw attachment ID is closed. Four regressions cover child/process slot
reuse, bootstrap/process slot reuse, send failure and spawn failure with an
unrelated reused slot. The normal session and radio policies are unchanged.

Boot114's separate exact 8 MiB-per-direction SSH proof passed in 26.249s with
actual .212 to .94:2222 endpoint evidence. It accepts that partial cold ONET
data boundary, not the PTY witness or full canonical desktop check. The
machine returned to stock SteamOS after the recorded init timeout; the exact
reset cause is unattributed. See results/deck-20261104/boot114/
{wifi-ONET-partial-proof.json,partial-acceptance.json,native-failure-log.txt}.
The full check was accepted in boot121 after the compositor queue correction
documented in WINDOWD-QUEUE.md. Boot118's payload-free first-error diagnostic
identified AppRead PeerClosed before cleanup; it did not establish the
production disconnect reason. A CPU reproduction independently proved that a
writable client's 33rd queued packet could be rejected before transport was
tried. The correction keeps the 32-packet bound and flushes before declaring
overflow; all physical Seat packets and edges retain FIFO semantics.

Boot121 passed all four existing graphics gates. Its real terminal proved
focus at 13.823s, returned the fresh nonce/arithmetic result at 13.995s, and
acknowledged session-specific firmware restoration at 14.067s. Both session
and PTY bridge exited 0; the fixture and init recorded success at 14.095s.
The subsequent fresh SSH upload/download checked 8 MiB per direction, both
exited 0, and matched payload hashes in 26.217s. SSH_CONNECTION recorded the
host .212 to Deck .94:2222 endpoint; USB retained HID/Seat with no Ethernet
network capability. This accepts the current cold sole-Wi-Fi ONET desktop,
real PTY lifecycle and cleanup. It does not claim retained TCP/association,
exact terminal text pixels, power management or system sleep.

Evidence: results/deck-20261104/boot121/{native-result.json,
native-desktop-proof-log.txt,wifi-ONET-proof.json}. The frozen source base is
4b9a9a26b9123e79b21f12264e3d609a2fe1cfec plus the accepted overlay
bb1ee80cf1b65d43a3edc5f087553809f87cb74cd984a6e0f4c75f9aa13f9222;
source archives are retained with the private release. The release's public
component records distinguish real allocated-section changes from ELF-only
build metadata. No private credential or enclosing-image identity is published.

All 27 CPU checks passed before that build: 13 native-library checks (including
seven queue regressions), seven builder/privacy checks, four bootstrap MOVE
checks and three first-error diagnostic checks. The native release build and
actual canonical builder also completed. The latter two helper suites run with:

```sh
rustc --edition=2024 --test dross/desktop/native/src/session_spawn.rs -o /tmp/session-spawn-tests
/tmp/session-spawn-tests
rustc --edition=2024 --test dross/desktop/native/src/session_diagnostic.rs -o /tmp/session-diagnostic-tests
/tmp/session-diagnostic-tests
```

The diagnostic records fixed-size launch/peer/counter state only on the first
error before cleanup. It polls the bridge process without waiting only for an
actual bridge read/write failure. Every run also prints a `steps` line: the
milliseconds after the first probe at which the terminal's Enter, the last
command byte and the shell's reply reached the fixture. A failed run prints the
last 256 bytes the shell wrote, escaped, with the nonce shown as `NONCE`.
