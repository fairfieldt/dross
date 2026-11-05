# Bounded compositor delivery

The native window server reads up to 256 Seat packets before its normal client
flush. Its application pending queue is bounded at 32. Previously the 33rd
queued delivery disconnected a client before trying the transport, even when
the application channel was writable. A CPU reproduction using the unchanged
production queue confirms this with identical idle Gamepad snapshots.

Boot118 recorded AppRead PeerClosed before fixture cleanup, with 413 physical
packets, 74 PTY bytes and no app command bytes. That identifies an app-side
closure. It does not establish that the pending-limit branch ran on hardware;
that branch had no reason log. Evidence is archived in
results/deck-20261104/boot118/native-latest-log.txt. The CPU reproduction proves
the scheduling defect independently.

The correction reuses the existing nonblocking FIFO send loop immediately
before declaring a full pending queue. It sends no more than the existing 32
queued packets per flush. ShouldWait retains the exact head and its attached
capability; successful send disarms a moved attachment before dropping the
pending record. If the peer is still blocked at 32, the same slow-client failure
remains. A hard send failure stops the connection without a retry loop. The
normal end-of-client flush uses the same function.

The direct clipboard-response path now reserves through that same 32-slot
helper; it was the only direct push bypassing the queue limit. No capacity,
input filtering, state deduplication, sleep or protocol change is introduced.
All input states, edges and control replies retain their original FIFO order.
Each client has its own bounded queue, so a blocked client does not prevent
another writable client from receiving its deliveries.

Terminal faults retain their first reason until disconnect. Only fault cases
log a reason and nontext message class; ordinary PeerClosed stays quiet. The
logs never include typed characters, clipboard text or other packet payloads.
The boot118 fixture's first-error-before-cleanup diagnostics remain unchanged.

Seven new CPU tests exercise the production helpers with injected transports:
writable 256-packet burst/order, the unchanged 32→33 boundary, transient
ShouldWait,
real slow-peer/other-client fairness, hard error and first-cause retention,
attachment MOVE ownership, and mixed input/control FIFO. Together with the
existing session, scanout, builder and ownership tests, 27 checks pass.
Boot121 accepted the corrected canonical cold desktop on the LCD Deck. All
four graphics gates passed, followed by real GUI input at 13.823s, the fresh
shell reply at 13.995s, session-specific firmware restoration at 14.067s, and
both checked child exits plus fixture PASS at 14.095s. A fresh sole-Wi-Fi ONET
SSH transfer checked 8 MiB in each direction in 26.217s, with both exits 0 and
matching payload hashes. No input filtering or fixture protocol change was
needed between the boot118 diagnostic build and this correction. The earlier
hardware disconnect reason remains unproven; boot121 accepts the corrected
end-to-end behavior. These are cold S0 desktop/data checks, with no power
endpoint or system sleep operation. See results/deck-20261104/boot121/
{native-result.json,native-desktop-proof-log.txt,wifi-ONET-proof.json}.
