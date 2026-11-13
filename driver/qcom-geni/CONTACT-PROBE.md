# Finite contact observation

`qcom-touch-contact-check` uses the accepted Cold5 authority and syscall125
Discover/Configure/Poll operations. It changes no kernel, IRQ or sensor policy.
Root must pack it with the qualified reporting2 kernel/init/DTB and fresh entropy.

After successful configuration it prints `TOUCH SCREEN NOW: drag one finger,
then lift.` It polls for at most eight wall-clock seconds and640 iterations,
sleeping12.5ms between polls. The independently armed18-second boot watchdog
remains active. This checker sends no GUI or seat input.

Every complete frame updates stable contact IDs. A missing frame preserves held
contacts; a complete empty frame records observed lifts. Coordinate changes on
existing IDs count as moves. The first24 transition rows are printed; total
counts include every decoded frame. The cached summary distinguishes complete
and empty frames from NoFrame, and observed lifts from local cancellation.

Exit0 requires an observed down, coordinate move and lift with no contacts held.
Exit2 means the healthy finite capture did not observe that full gesture. A
transport/semantic failure prints the cached counts, locally invalidates held
contacts and exits1; it never retries or resets/reconfigures the sensor. On a
healthy deadline with a finger still held, local cancellation is reported
separately and cannot satisfy observed lift. Kernel custody remains until reset.

The source helper tests cover ID reordering/multiple contacts, full lift versus
NoFrame, atomic malformed/time/epoch refusal, incomplete gestures, local cancel,
and mandatory healthy complete seed. Native capture records all actual linked
inputs before/after compilation; it performs no phone operation.
