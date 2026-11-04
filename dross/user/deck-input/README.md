# Deck input and physical test witness

`deck-input` owns the LCD FTS3528 HID-over-I2C panel. `deck-inputcheck` is a
separate native, bounded Seat consumer for physical acceptance. It accesses no
hardware and changes no desktop protocol or product behavior. Boot80 physically accepted the tested gamepad subset; touchscreen transport
still produced no raw input and is not accepted.

The descriptor capture is `results/deck-20261104/hardware-input-pm.json`:

- FTS3528 `0018:2808:1015.0004`: all bundled descriptor bytes match. Input report1
  is60 bytes: report ID, four14-byte contacts, scan time and contact count. Each
  contact has position and tool-center X/Y pairs, plus16-bit width/height. A
  zero count continues a multi-packet frame at the same scan time; up to the
  descriptor's logical count limit16 is assembled before selecting/releasing a
  pointer contact. The
  current decoder follows one tip contact and maps panel coordinates800×1280
  into the desktop's1280×800 clockwise output orientation.
- Valve `28de:1205` vendor interface: all bundled descriptor bytes match. It
  describes64 opaque vendor bytes; it does not declare semantic button usages.
  Semantic button/axis mapping comes from pinned Linux
  [`hid-steam.c`](https://github.com/torvalds/linux/blob/5619b098e2fbf3a23bf13d91897056a1fe238c6d/drivers/hid/hid-steam.c),
  `steam_do_deck_input_event`. The current decoder matches the known state
  header `01 00 09`, firmware length56/64, signed sticks at48/50/52/54 and
  analog triggers at44/46. Stick Y is inverted, `-32768` is safely clamped and
  triggers are capped at32767. Controller mappings required no change.

| Seat bit | Button | USB report byte.bit |
| --- | --- | --- |
|0,1,2,3|A,B,X,Y|8.7,8.5,8.6,8.4|
|4,5|L1,R1|8.3,8.2|
|6,7|Select,Start|9.4,9.6|
|8,9|Steam,QAM|9.5,14.2|
|10,11|L3,R3|10.6,11.2|
|12,13,14,15|Up,Right,Down,Left|9.0,9.1,9.3,9.2|
|16,17|L4,L5|13.1,9.7|
|18,19|R4,R5|13.2,10.0|
|20,21|left-pad,right-pad click|10.1,10.2|
|22,23|L2,R2 digital/full press|8.1,8.0|

The deeper descriptor audit found the original touchscreen decoder required an
incorrect36-byte/eight-byte-contact layout. It therefore ignored real report1
packets and treated a tool-center coordinate as Y. The corrected layout is
covered by an independent HID short-item walker over the captured descriptor:
reports are generated from its field offsets/counts/limits, including repeated
X/Y, alternate report IDs, maximum coordinates and multi-packet contact counts.
The native owner logs the first packet for each report ID and its first decoded
contact. Driver logic is CPU-validated; touchscreen physical acceptance remains
pending. Existing synthetic36-byte tests were corrected to the real layout.

The witness consumes the actual `oscar_desktop::protocol::Packet` decoder and
logs initial pointer/gamepad states, first pointer motion/down/up, each button's
first down/up, bounded raw button-mask transitions and first changes of each
axis group. Final counters include each button's transitions, axis ranges,
packet opcodes and the serial/window IDs actually present in Seat packets.
HID report/contact IDs and source-device identities are absent from Seat and
cannot be reconstructed. An isolated image or the user's timed physical action
must distinguish touchscreen from trackpad/mouse. Small axis changes may be
stick noise; ranges/logged values do not alone prove a deliberate stick action.
Initial held states are logged as baselines, not observed press/release cycles.

## Isolated native test

Build from `dross/`:

```sh
cargo test -p deck-input --lib --locked --target-dir ../target/deck-inputcheck
cargo build -p deck-input --bin deck-inputcheck --release --features native \
  --locked --target x86_64-unknown-none --target-dir ../target/deck-inputcheck
```

Give the witness the exclusive peer of the channel receiving the existing input
producers. Do not duplicate or replace a live GUI's Seat peer. Init example:

```text
channel input-ready
native deck-inputcheck @input-seat=seat @input-ready=ready %input-ms=60000
require input-ready 2000 6465636b2d696e707574636865636b2072656164790a
```

The ready acknowledgement is exactly `deck-inputcheck ready\n`. `%input-ms`
accepts1..600000ms; default60000. With no required class mask the witness drains
for that duration and exits0 if packets/transport are valid; exit0 alone does
not accept any physical input. Read the observed counters and user action.
No keyboard text/key contents or non-input payloads are logged.

Optional `%input-required=MASK` exits early only when those observed transition
classes have all arrived, or exits1 at the deadline if incomplete:

| Mask | Observed class |
| --- | --- |
|1|Pointer motion|
|2,4|Pointer press, release after an observed press|
|8,16|Gamepad press, release of an observed pressed button|
|32,64|Left/right stick pair changed|
|128,256|Left/right analog trigger changed|

A first pointer report already down is only a baseline; lift and tap again to
observe the complete down/up cycle. Use multiple taps/drag/lift, both sticks,
each trigger, Steam/QAM and grips during the acknowledged test interval.
Volume/power events use their existing platform owners, not this Seat witness.

## Native80 physical evidence

`results/deck-20261104/boot80/native-latest-log.txt` recorded matching down/up
mask`00c00f3f`: A/B/X/Y, L1/R1, Steam/QAM, L3/R3 and digital L2/R2. Both sticks
produced large signed ranges and both analog triggers reached32767.
No raw touchscreen packet arrived despite the user trying taps/drags. Its
descriptor matched and the corrected60-byte decoder was present; that does
not establish working touch transport. The12 pointer packets had no movement
and do not count as touchscreen proof. D-pad, grips, volume and power were not
tried and remain untested. The observed100-second human response motivated
allowing the explicit witness duration up to600 seconds.
