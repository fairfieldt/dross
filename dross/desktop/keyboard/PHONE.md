# The system keyboard on phones

A redesign of the on-screen keyboard for the OnePlus 6 and 6T, where it takes too much of the screen and its keys
are the wrong shape for thumbs. Part 1 is the design. Part 2 is how to build and check it. The Deck's keyboard is not
changed by any of this.

The phone classes, keyboard layout, typing strip and labels described below are implemented. The committed Deck snapshot covers the large class. Reproduce the phone input and lock flow with `aarch64/test-phone-input.py` on an AArch64 Mac. The following measurements and plan record the design baseline. Source read for it: `desktop/keyboard/src/lib.rs`,
`desktop/core/src/server_input.rs`, [TOUCH.md](../TOUCH.md), `aarch64/phone.py`, at main `c848f67c`.

## Part 1. Design

### 1.1 What's wrong today

Measured from the code and from a 6T portrait screenshot (`results/dock-icons-touch-check-updated/typed.png`):

| | Units | On the 6T's glass |
|---|---|---|
| Screen, portrait | 360 × 780 | 68 × 148 mm |
| Keyboard panel | 260 | 49 mm |
| Navigation strip under it (Home, Search, Keys) | 48 | 9 mm |
| Both together | 308, 39% of the screen | 58 mm |
| One row of keys | 65 | 12.3 mm |
| A letter key | 36 × 65 | 6.8 × 12.3 mm |
| Left for the app | 472 | |

One unit is three pixels, and the 6T has 402 pixels to the inch, so a unit is 0.19 mm. (The OnePlus 6 is the same
density and 360 × 760.)

For comparison, the same four rows elsewhere:

| | Four rows | One row |
|---|---|---|
| iPhone, portrait | 216 pt = 33.7 mm | 8.4 mm |
| Android's own keyboard (AOSP LatinIME phone default, 205.6 dp; recalled, not re-read) | 32.6 mm | 8.2 mm |
| iPhone, landscape | 162 pt = 25.2 mm | 6.3 mm |
| dross today, portrait | 49.3 mm | 12.3 mm |
| dross today, landscape (170 units) | 32.2 mm | 8.1 mm |
| dross on the Deck (320 units at scale 1, 0.117 mm a unit) | 37.6 mm | 9.4 mm |

So the portrait keyboard is half again as tall as either phone keyboard. The cause is that heights were picked in
units without converting to millimetres: 320 units is right on the Deck and 260 is far too many at three pixels each.
The Deck's numbers are already where they should be, which is why this document leaves the Deck alone.

Other faults, in the order they cost the user:

1. **The strip under the keyboard.** While typing, Home, Search and Keys sit 9 mm tall directly under the space bar.
   A thumb aimed at `123` or space that lands low opens Home or the launcher. Search has nothing to do with typing.
2. **Landscape leaves the app 142 of 360 units.** Keyboard 170 plus strip 48 is 61% of the screen.
3. **Landscape keys are 68 units (13 mm) wide.** The two halves fill the width, so the inner columns are a long
   reach for a thumb coming from the edge.
4. **Dead margins.** Beside `a` and `l` in portrait is a half-key of nothing. Both phone keyboards give that space
   to `a` and `l`.
5. **Words on keys that everyone draws as symbols**: `Shift`, `Bksp`, `Space`, `Hide`, in the small bitmap font,
   beside an interface set in Noto Sans.
6. **Function keys look like letters.** Nothing distinguishes Shift, `123`, erase and Return at a glance.
7. **No comma** on the letters page.
8. **Numbers and phone numbers** get a row of ten small digits instead of a number pad.

### 1.2 The design, portrait

```text
 360 units
┌──┬──┬──┬──┬──┬──┬──┬──┬──┬──┐  4 units of panel above the first row
│q │w │e │r │t │y │u │i │o │p │  row 1   45 units
├──┼──┼──┼──┼──┼──┼──┼──┼──┼──┤
 │a │s │d │f │g │h │j │k │l │    row 2   45   (the margins belong to a and l)
┌┴──┼──┼──┼──┼──┼──┼──┼──┼──┴┐
│ ⇧ │z │x │c │v │b │n │m │ ⌫ │  row 3   45
├───┴┬─┴┬─┴──┴──┴──┴─┬┴─┬┴─┬─┴──┤
│123 │, │            │' │. │ ⏎  │  row 4   45
└────┴──┴────────────┴──┴──┴────┘  panel: 184 units, 34.9 mm
│              ═══             ▾ │  strip: 24 units, 4.6 mm
└────────────────────────────────┘
```

| | Today | New |
|---|---|---|
| Panel | 260 | 184 |
| Strip while the keyboard shows | 48 | 24 |
| Both | 308 (39%) | 208 (27%) |
| One row | 65 units, 12.3 mm | 45 units, 8.5 mm |
| Left for the app (6T) | 472 | 572, a fifth more |

**Rows.** Four rows of 45 units under 4 units of panel. 45 units is 8.5 mm, the pitch both phone keyboards use.

**Keys.** Every key owns a *cell*, which is where a touch counts, and draws a *face* inside it: the cell less 2 units
at each side and 3 above and below. Cells tile the panel with no gaps, so there is nowhere on the keyboard a touch
does nothing.

| Row | Cells, start to end (widths in units) |
|---|---|
| 1 | `q w e r t y u i o p`, 36 each |
| 2 | `a s d f g h j k l`, faces 36 each starting at 18. The cell of `a` runs from 0 and the cell of `l` to 360 |
| 3 | Shift 54, `z x c v b n m` 36 each, Erase 54 |
| 4 | `123` 50, `,` 32, space 148, extra 32, `.` 32, Enter 66 |

The top row's cells include the 4 units above them. "Extra" is `'`, or `@` in an email field, or `/` in an address
field, as today.

**No Hide key.** Hiding moves to the strip (below). Its place in the bottom row goes to the comma.

**Symbols instead of words.** Shift, Erase and Enter draw a mark, not a word: an up arrow, a left-pointing erase
mark, a return arrow. The space bar is blank. Enter shows its word instead of the arrow when the field asks for an
action: Done, Next, Search, Send, Go. `123` and `ABC` stay as text.

**Two kinds of key.** Letters, digits, punctuation and space have the control face color, as now. Shift, `123`,
Erase and Enter have a darker face (the panel color one step lighter), so the eye separates what types from what
acts. Enter is the yellow tab color when it will perform an action other than a new line. A latched Shift is yellow,
as now. All keys keep the bevel.

**Labels** are Noto Sans, the interface's own face, 18 units tall for letters, drawn from masks made at build time.
The keyboard stays free of the text stack at run time.

**Long press** on a letter gives its accent, as today.

### 1.3 The strip while the keyboard shows

The strip under the keyboard becomes 24 units and loses its three words:

- In the middle, a short grooved bar, drawn with the bevel. Dragging up from anywhere on the strip goes Home, as it
  does today. A tap in the strip no longer goes Home or opens the launcher.
- At the end, a down-pointing mark: tap it to hide the keyboard. Its cell is the end third of the strip.
- Search is not offered while the keyboard is up. It is one drag away: Home, then Search.

When the keyboard hides, the strip is the 48-unit Home, Search, Keys strip again, unchanged.

This is what removes the accidental Home and launcher under the bottom row: the only tap target left in the strip is
at the far end, away from space and `123`, and the only thing next to space is a drag.

### 1.4 Landscape

```text
 780 units (760 on the OnePlus 6)
┌──┬──┬──┬──┬──┐                                      ┌──┬──┬──┬──┬──┐
│q │w │e │r │t │                                      │y │u │i │o │p │   34 units a row
│a │s │d │f │g │               (nothing)              │h │j │k │l │⌫ │
│⇧ │z │x │c │v │                                      │b │n │m │  ⏎  │
│123│, │ space │                                      │ space │' │. │
└──┴──┴──┴──┴──┘                                      └──┴──┴──┴──┴──┘
│                              ═══                                  ▾ │   strip 24
```

| | Today | New |
|---|---|---|
| Panel | 170 | 140 (4 + four rows of 34) |
| Strip | 48 | 24 |
| Both | 218 (61%) | 164 (46%) |
| Left for the app | 142 | 196, over a third more |
| Key width | 68 units, 13 mm | 40 units, 7.6 mm |

Each half is five columns of 40 units against its own edge of the screen, so every key is within a thumb's sweep
from the corner. The middle is empty and types nothing, as now. Rows of 34 units are 6.4 mm, the iPhone's landscape
pitch.

| Row | Left half | Right half |
|---|---|---|
| 1 | `q w e r t` | `y u i o p` |
| 2 | `a s d f g` | `h j k l` Erase |
| 3 | Shift `z x c v` | `b n m` Enter (80) |
| 4 | `123` 60, `,` 40, space 100 | space 100, extra 50, `.` 50 |

Cells and faces as in portrait. The outer columns' cells run to the screen's edge.

### 1.5 The utility row and the number pad

**Code and Terminal fields** keep their extra row (Esc, Tab, Ctrl, Alt, Cmd and the four arrows). It is added above
the letters at 34 units instead of being squeezed out of them: panel 218 in portrait, 174 in landscape. Its keys
have the darker face.

**Number and Phone fields** get a pad instead of letter-shaped rows: three columns of digits with `0` centred under
them, and a fourth column of Erase, the field's punctuation (`.` `-` for numbers; `+` `#` `*` for phones), and
Enter. Same panel height as the letters, so the app doesn't jump when focus moves between a text and a number field.
In portrait the pad fills the width; in landscape it is 320 units against the end edge.

### 1.6 What stays as it is

Everything about behavior that TOUCH.md describes: highlight on down, commit on release, slide to correct, cancel
outside; two contacts for held Shift; double-tap Shift for Caps Lock; long-press accents; repeat on Erase and arrows;
the symbols pages' contents; what Enter does for each action; privacy modes; the protocol with the window server.
The Deck's keyboard, both orientations, pixel for pixel.

### 1.7 Later, and why not now

- **A balloon showing the pressed key above the finger.** Both phone keyboards have it, and shorter keys make it
  more useful. The top row's balloon has to draw above the panel, and the panel is one reserved rectangle with no
  overlay. It needs a window-server change of its own.
- **Capital letter at the start of a sentence, and two spaces for a full stop.** Both need the text before the
  caret and a policy for when not to; TOUCH.md records that the keyboard changes nothing by itself today.
- **Dragging on the space bar to move the caret.**
- **Rounded corners and the notch.** Not modelled anywhere yet; the 24-unit strip keeps the bottom row clear of the
  corner radius meanwhile.

## Part 2. Engineering

### 2.1 Ground rules

- Read `AGENTS.md` at the repository root and follow it. Read [TOUCH.md](../TOUCH.md) and `aarch64/PHONE.md` in
  full, then `desktop/keyboard/src/lib.rs`, `desktop/keyboard/src/bin/oscar-keyboard.rs`,
  `desktop/keyboard/tests/behavior.rs` and `desktop/core/src/server_input.rs`.
- The keyboard stays `no_std`, with no text stack, no allocation it doesn't have today beyond the key list, and no
  new dependency at run time.
- No options, switches or settings. The geometry is chosen from the screen's size in units, as today.
- The Deck class must not change. That is a test (2.6), not a hope.
- Other tasks are working on the phones. Never touch a real phone, adb, fastboot or gpuq. Keep the change to the
  files in 2.7, and rebase on `origin/main` before each push, since `server_input.rs` may move under you.
- Format only touched files: `rustfmt --edition 2024 --config skip_children=true FILE`.

### 2.2 Classes

One function decides, in `oscar-desktop` (`core`), used by both the window server and the keyboard so they can't
disagree. Today `Server::keyboard_height` and `oscar_keyboard::panel_height` are two copies of the same rule; replace
both with it.

```rust
pub enum KeyboardClass { PhonePortrait, PhoneLandscape, Large }
pub fn keyboard_class(width: u32, height: u32) -> KeyboardClass  // units
// height < 500 → PhoneLandscape; else width < 600 → PhonePortrait; else Large
pub struct KeyboardMetrics { pub panel: u32, pub utility: u32, pub strip_shown: u32, pub strip_hidden: u32 }
```

| Class | Panel | Utility row adds | Strip, keyboard shown | Strip, hidden |
|---|---|---|---|---|
| PhonePortrait | 184 | 34 | 24 | 48 |
| PhoneLandscape | 140 | 34 | 24 | 48 |
| Large (Deck) | 320 | 0 (taken from the rows, as now) | 48 | 48 |

`Large` keeps today's layout code path untouched: same rows, same Hide key, same strip.

### 2.3 Keyboard crate

- `KeyCap` gains `cell: Rect` (hit area) beside `rect` (face), and `kind: Face` (`Types` or `Acts`) and a
  `mark: Option<Mark>` (`Shift`, `Erase`, `Return`). `hit` tests cells. For `Large`, `cell` is today's inflated
  rectangle, so its behavior is unchanged.
- Layout for the two phone classes is a table of rows as in 1.2, 1.4 and 1.5: write it as data (label, action,
  width, kind), not as arithmetic scattered through `layout`. Widths in a row must sum to the row's width; assert
  it in a test, not at run time.
- `Action::Hide` stays in the enum for `Large`. The phone classes have no Hide key.
- `paint`: faces by kind; marks from small built-in one-bit pictures (about 16 × 16 units), drawn in the ink color;
  space blank; Enter's word when the action isn't Newline.
- The panel's height comes from `KeyboardMetrics`, plus the utility row when the field's purpose is Code or
  Terminal. The panel therefore changes height when focus moves between such a field and another; the server
  already sizes the reservation from the panel's canvas, so check that path in the guest (2.6).

### 2.4 Window server (`core/src/server_input.rs`)

- `NAV` stops being one constant on mobile. Add `fn nav_height(&self) -> u32`: `strip_shown` when the session is
  mobile and the keyboard is visible, else `strip_hidden`; the desktop taskbar case is unchanged. Use it everywhere
  `NAV` is used today: `work_size`, `panel_rect`, the pointer test for the strip, `paint_shell`, and the blit of the
  panel.
- Pointer in the strip, phone classes, keyboard visible: a release more than 24 units above where it went down goes
  Home (as today); otherwise a release whose press began in the end third hides the keyboard; anything else does
  nothing. Keyboard hidden, or `Large`: exactly today's rule.
- `paint_shell`, phone classes, keyboard visible: the strip in the panel color with its bevel, a grooved bar 48
  units wide centred, and the down mark centred in the end third. No words.
- Showing or hiding the keyboard now also changes the strip's height, so the app's work area changes by both. It
  must arrive as one `Configure`, not two.

### 2.5 Labels

A `build.rs` in `desktop/keyboard` rasterizes, on the build host, the characters the keyboard can show (both letter
cases, digits, the symbol pages, the accents in `accent`, and the words 123, ABC, Done, Next, Search, Send, Go, Esc,
Tab, Ctrl, Alt, Cmd) from `desktop/fonts/NotoSans-Regular.ttf` with `oscar-text`, into A8 masks at 18 units for
single characters and 13 for words, and writes them as a generated table (`OUT_DIR`). `oscar-text` is a
build-dependency only. `paint` blends a mask in the ink color; a character with no mask falls back to the bitmap
font, as now. `Large` keeps the bitmap font, so that its pixels don't change.

Do this milestone last. If the build-time rasterizing can't be made to work without adding a run-time dependency,
stop and report; the rest stands without it.

### 2.6 Checks

Host, from `dross/desktop`:

```sh
cargo test -p oscar-keyboard
cargo test -p oscar-desktop            # core, including tests/desktop.rs
cargo clippy -p oscar-keyboard -p oscar-desktop --all-targets -- -D warnings
```

Tests to have, in `keyboard/tests/`:

- For each of 360×780, 360×760, 780×360, 760×360: panel height as the table; every letter once; cells tile the
  panel exactly (no overlap, no uncovered unit: test every unit of the panel belongs to exactly one cell, except
  the landscape middle, which belongs to none); every face is inside its cell; every row's widths sum.
- Physical size: with 0.1896 mm a unit, each phone-class letter cell is at least 6.4 mm wide and 6.4 mm tall, and
  the panel is at most 36 mm in portrait.
- A touch in the margin left of `a` types `a`; right of `l` types `l`; in the 4 units above `q` types `q`.
- No key has `Action::Hide` in the phone classes; one does in `Large`.
- Comma and the field's extra key are both present; Email gives `@`, Url gives `/`.
- Number and Phone purposes: the pad's keys, and the same panel height as letters.
- Code and Terminal: the utility row is there and the panel is 34 taller.
- **Large is unchanged**: before changing anything, add a test that records every key's label, action and rectangle
  for 1280×800 and 800×1280, on every page and purpose, as a committed snapshot, and a golden hash of the painted
  panel for each. Commit that test first, alone. It must still pass, untouched, after every later commit.
- Every existing behavior test still passes with only its coordinates updated (they find keys by action, so most
  need nothing).
- Painted goldens for the phone classes: letters, shifted, symbols, number pad, utility row, an action Enter, in
  both orientations. Write each picture to `target/keyboard-actual/` and compare by hash, as
  `ui-gallery/tests/golden.rs` does. Look at every picture before accepting it.

In `core/tests/desktop.rs`: the work area with the keyboard shown and hidden for each class; a tap in the strip's
start and middle does nothing while the keyboard shows; a tap in its end third hides it; a drag up goes Home; one
`Configure` per show or hide; `Large` behaves as before.

**The phone guest**, under HVF on this Mac (never x86, never TCG here). `aarch64/phone.py --check` finds keys
through `keyboard/examples/layout.rs`: extend that example's JSON with the strip's height and the hide mark's
rectangle, keep the key names it prints (`Shift`, `Bksp`, `Enter`, and `Hide` for the hide mark wherever it is),
and change `phone.py` to use them instead of its fixed 48. Then, each with a `timeout`:

```sh
python3 dross/aarch64/phone.py --check --out dross/target/kb-6t-portrait
python3 dross/aarch64/phone.py --no-build --check --orientation landscape --out dross/target/kb-6t-landscape
python3 dross/aarch64/phone.py --no-build --check --device deck --out dross/target/kb-deck-landscape
python3 dross/aarch64/phone.py --no-build --check --device deck --orientation portrait --out dross/target/kb-deck-portrait
```

All four must pass. Look at the saved screenshots of the two phone runs yourself: the keyboard's height against the
screen, nothing clipped, the strip, the app filling the space above. Compare the Deck screenshots with the ones
from a run on unchanged `origin/main` and confirm the keyboard's pixels are identical. Delete the output
directories when done, after noting the results.

### 2.7 Files

`desktop/keyboard/` (`src/lib.rs`, `build.rs`, `Cargo.toml`, `examples/layout.rs`, `tests/`),
`desktop/core/src/server_input.rs`, a small new module in `desktop/core/src/` for the class and metrics,
`desktop/core/tests/desktop.rs`, `aarch64/phone.py`, and [TOUCH.md](../TOUCH.md) (the geometry table and the
paragraphs on Hide and the strip). `oscar-keyboard.rs` only if the panel's height can no longer be fixed at start.
Nothing else.

### 2.8 Milestones

One commit each, pushed, with its checks passing. Boot the phone guest and look at a screenshot before committing
any milestone from 2 on.

| # | Build | Done when |
|---|---|---|
| 1 | The `Large` snapshot and golden test, on unchanged code | It passes, and is committed alone |
| 2 | Classes and metrics in `core`; phone portrait and landscape geometry with cells, faces and no Hide key; the server's strip height and strip behavior; `layout.rs` and `phone.py` | Host tests of 2.6 for geometry and strip; all four guest checks; phone screenshots looked at |
| 3 | Two kinds of key, the marks, blank space, Enter's word and yellow action Enter | Goldens; guest screenshots |
| 4 | The utility row on top; the number pad | Tests and goldens; a guest run that focuses a Terminal or Code field if the profile has one, else say it wasn't seen there |
| 5 | Noto labels from build-time masks | Goldens; guest screenshots; `Large` test still untouched and passing |
| 6 | TOUCH.md brought up to date | It describes what was built |

### 2.9 What only a hand can tell

QEMU shows layout, not reach or accuracy. After milestone 5 the numbers in 1.2 and 1.4 want a person typing on a
real 6T: whether 8.5 mm rows are comfortable, whether the 24-unit strip is easy enough to drag from, and whether the
landscape halves sit under the thumbs. Expect to adjust the row height by a few units from that; it is one table.
