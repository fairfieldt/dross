# Buttons stage 7: key events through the seat owner

Written 2026-11-12 against `phone/buttons`. Hardware facts below are from results/oneplus-6/port-20261111/buttons/
(pmic-inv-2, attended-1, irq-slider-2, irq-keys-2, vibra-3, led-2 to led-5); nothing in stage 7 has run on the phone.

## What stage 7 is

The plan's section 2 items 3 and 4: the desktop seat receives `Input::SeatKey` for power, volume up and volume down
(usages `0x66`, `0x80`, `0x81`), and a test window shows the key names. Today the phone's keys reach only the check
programs' console lines.

## Design

Touch is the model (`user/qcom-platform/src/touch_ipc.rs`, `qcom-touchd.rs`, `phone/windowcheck/src/touch.rs`). Only
the supervisor that owns the OSCR seat sends input to the compositor; the hardware reader is a separate worker that
talks to it over one private channel.

- **Worker `qcom-buttonsd`** (new, `dross/user/qcom-buttons/src/bin/`): holds the PMIC read grants for PON and
  GPIO5/6 and the four pin pages (the same grants as the `keys` check), polls every 10 ms with the library's debouncer
  (`Keys::poll`), and sends one `ipc::Record` (`BTW1`, 48 bytes, no handles) per debounced edge. It steps the finite-boot
  guard (`KEY_WAIT_STEP`) only while a session is armed, exactly as the keys check does. Interrupts are an upgrade for
  later (sleep needs them); polling is proven on the phone (keys-1, attended-1).
- **Receiver in the supervisor** (`windowcheck`, later the real session): `ipc::Receiver::accept(bytes, handles)` checks
  magic, version, a sequence from 1 without gaps, one epoch, no handles, and no press of a key already down. Each
  `Output::Key` becomes `Input::SeatKey { usage, state, modifiers: 0 }`. A terminal record or a vanished worker
  (`Receiver::abandon`) yields releases for every key still down, so a dead worker cannot leave a key stuck.
- **Test window**: `windowcheck` already draws a touch cue layout (`touch_cue.rs`). Add a one-line key panel that lists the
  last key and its state; copy short and instructional ("Press volume down"). The seat message is the proof, not the panel.
- **Slider and hall**: no seat message exists; the worker logs changes only (plan section 6.4). Not in stage 7.
- **Power key policy** (screen off, suspend) is the sleep plan's. Stage 7 only reports the key.

## What exists on the branch

- `qcom-buttons`: debounce, polarity, slider decode, event records, `ipc` (record encode and decode, receiver, release
  rule) with 18 host tests.
- Hardware proof of the inputs: polling for all three keys and the slider (attended-1), and slider
  interrupts (irq-slider-2). The PMIC key interrupt path failed on irq-keys-2 (the line was masked after one wake) and has a
  fix in irq-keys-4 that is unconfirmed; stage 7 does not need it.

## Work, in order

1. Host (done here): record format, receiver and release rule with tests.
2. `qcom-buttonsd` binary over the existing polling code, plus its init line; builds for aarch64; no seat yet. Unattended
   boot: starts, sends nothing, ends cleanly. About 1 boot.
3. Supervisor bridge in `windowcheck` (`buttons::Bridge` next to `touch::Bridge`): accept records, send `SeatKey`, release on
   terminal. Host test with a fake seat sink and the receiver. No boot.
4. Key panel in the test window; `windowcheck` image with both workers. Attended: one press of each key, the window shows
   it, the seat log shows `SeatKey` pairs. About 2 boots (one unattended, one attended), batched with another attended session.
5. Repeat: 5 boots with 20 presses per key (plan section 2 item 1), after the window works. Needs the person present for
   about 15 minutes; the guard allows 60 s per boot, so the 20 presses are spread over boots or the long-session rule
   (#2035) is needed first. Ask for it rather than assume.

## Risks

- **Watchdog span**: a boot can pet only 60 s from arming. A key panel that must wait for a person needs the same rule as
  the keys check, or the long-session rule.
- **Seat ownership**: the compositor and its seat are in `windowcheck` today, not in a shared session. The bridge lands
  there first; moving it into the real session is the desktop owner's change.
- **Key held at start**: the debouncer reports no event for a key already down; the first release is then an unpaired
  release, which the receiver refuses. The worker must start by sending nothing for held keys and swallow their first release.

## Status (stage 7 round, branch phone/buttons-stage7)

Built and host-tested: `qcom_buttons::worker` (the worker's logic, 12 tests, including held-at-start keys, a settled
slider, transient pin readings and sequence numbers through the wire format), `ipc` with a slider state record, and
`phone/buttonsbridge` (records to `Input::SeatKey`, release on terminal, vanish, read or seat failure, 10 tests). The window
server's keyboard now names the phone's keys: usages `0x80`, `0x81` and `0x66` are `Key::VolumeUp`, `Key::VolumeDown` and
`Key::Power` on every layout (`desktop/core`, wire codes `0x11001c` to `0x11001e`); they type nothing. The slider is a state kept in
the bridge (`Bridge::slider()`), not keys. `user/phone-buttonsd` is the worker binary (polled keys, slider pin interrupts armed
through the kernel's named controls, guard steps every 100 ms) and its own supervisor in `selftest` mode.

Not done: wiring into `phone/windowcheck` (or the phone shell's supervisor). That needs the private Turnip SDK to build and
test, which this task does not have; `buttonsbridge`'s crate docs give the exact calls, and `pump` is tested against a fake channel.
