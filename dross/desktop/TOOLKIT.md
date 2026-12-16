# Oscar GUI toolkit design

The toolkit replaced Trash's immediate-mode controls. Its original 2026-11-03
phase plan below is historical; current source uses OSCR3 and includes the
[trusted keyboard/editing API](TOUCH.md). See [STATUS.md](../STATUS.md) for
profile-specific acceptance. The visual recipe in [README.md](README.md) is
unchanged.

## Goals

1. Native applications get a standard set of controls that behave consistently.
2. Any Unicode text displays and edits correctly in every control, from the first
   release. Text support is not retrofitted.
3. Applications can be translated, including into right-to-left languages, without
   changing their code.
4. Controls work from the keyboard alone, and tests can drive them without pixels.
5. The toolkit stays `no_std + alloc`, so it runs natively, in Linux-environment
   programs and on the host, as `oscar-desktop` does today.

Not goals for the baseline: animation, a style language, a markup or designer tool,
a GPU renderer, translucency, fractional scaling, screen reader support and a
Japanese or Chinese input method. The design leaves room for each of these.

## Where things stand

| Area | Today | Needed |
|---|---|---|
| Fonts | Proportional, shaped, with fallback across scripts, through `oscar-text` | More regional CJK faces |
| Text widths | Measured layout | |
| Controls | All of the baseline: see [Controls](#controls). `ui-gallery/src/controls.rs` has a window with every one | What's next there |
| Keyboard | Seats report physical keys; layouts, dead keys, composition and multi-scalar text in the window server | A real input method, Apple keyboards behind a hub |
| Pointer | Both buttons and the wheel; touch arrives as the pointer; controls and popups name the cursor | Enter and leave, gestures |
| Windows | Resizable by the user if the program says so; 8 Mi pixels in all on either server; more windows through `open_another`, and related and modal ones through `Ui::open_child`; popups past the window, or drawn inside it where they can't be | Programs asking for a size |
| Clipboard | UTF-8 text between programs, up to 1 MiB | Other types |
| Locale | Preferences, catalogs, plurals, numbers, dates, sorting, case mapping and pseudo-locales; controls and the window's title bar mirror | Real translations, of which the form window's Arabic and Japanese are the only ones |

## Architecture

```text
application
  └─ oscar-ui     controls, layout, focus, events, theme, semantics
       ├─ oscar-text   fonts, shaping, line breaking, bidi, editing, glyph cache
       ├─ oscar-intl   locale, message catalogs, numbers, dates, plurals, sorting
       └─ backend      native windowd client / host / headless
```

The crates live under `dross/desktop/`. `oscar-ui` is a library in the client's
process, and applications draw their own pixels, as `DESIGN.md` already requires. The
server gains no widgets. A malformed string or a shaper bug can therefore only take
down the application that hit it.

### Retained tree and an event loop the application owns

The toolkit keeps a retained tree of controls, and the application pulls events from
it in a loop. It does not use callbacks.

```rust
let options = UiOptions { width, height, scale: 1, text, intl };
let mut ui = Ui::open(backend, options)?;

let root = ui.root();
let form = ui.add(root, Row::new());
ui.add(form, Label::new(m::file_name()));
let name = ui.add(form, TextArea::field().label(m::file_name()));
ui.set_flex(name, 1);

let row = ui.add(root, Row::new().at_end());
let cancel = ui.add(row, Button::new(m::cancel()).cancel());
let save = ui.add(row, Button::new(m::save()).default());
ui.focus(name);

loop {
    match ui.wait(u64::MAX)? {
        Event::Activated(id) if id == save => {
            if let Some(field) = ui.get(name) {
                store(field.text());
            }
            break;
        }
        Event::Activated(id) if id == cancel => break,
        Event::CloseRequested => break,
        Event::Ready(source) => service_network(source),
        _ => {}
    }
}
```

Why retained, rather than immediate mode:

- A text field holds real state: its buffer, selection, composition, undo history and
  shaped layout. Measurements below show that shaping should not be repeated each
  frame.
- Layout needs to measure before it places. Immediate mode draws as it goes, so it
  can't align a label to a field that hasn't been measured yet.
- Damage tracking, keyboard order and test queries all need a tree that exists between
  frames.
- It maps directly to the planned C bindings: opaque IDs, flat functions and an event
  struct.

Why pull events rather than callbacks:

- Application state stays in the application, with no `Rc<RefCell<_>>` or borrow
  conflicts between callbacks and the tree.
- It matches how Oscar services already work: drain bounded batches, then wait with a
  deadline. `DESIGN.md` rules out callbacks into client code at the server boundary,
  and the toolkit keeps the same shape.

Rejected: a reactive or declarative framework. It needs more machinery, and the
reasons to accept that machinery (large, rapidly changing web-style UIs) don't apply
to the baseline. Also rejected: adopting an existing Rust toolkit whole, because each
one brings its own renderer, platform layer or DSL and we would still need to replace
its look and its windowing.

### API at a glance

| To | Call |
|---|---|
| Open a window | `Ui::open(backend, UiOptions { width, height, scale, text, intl })` |
| Add a control | `ui.add(parent, Button::new(m::save()).default())` gives an `Id<Button>`; `ui.root()` is the first parent |
| Share room | `ui.set_flex(id, 1)`, `ui.set_min_size(id, width, height)`, `Row::new().gap(4).at_end()` |
| Read or change one | `ui.get(id)`, `ui.update(id, \|widget, cx\| widget.set_text(cx, "..."))`; `ui.update_in_place` for a change that keeps its size and asks for what to redraw |
| Stop or hide one | `ui.set_enabled(id, false)`, `ui.set_visible(id, false)`, `ui.remove(id)` |
| Move the keyboard | `ui.focus(id)`, `ui.report_focus(id)` for `Event::FocusChanged` |
| Hear what happens | `ui.wait(deadline)` gives an `Event`; several windows go through `AnyWindow::wait` |
| Set the title or allow resizing | `ui.set_title(&text)`, `ui.set_resizable(min_width, min_height)` |
| Ask something | `Alert::new(title, message).confirm(label).open(&mut ui)`, `Dialog::new(&ui, title)`; `OpenDialog::handle` says the answer |
| Choose a file | `ui.open_child(width, height, &title, Relation::Modal)`, then `FileDialog::open` or `FileDialog::save` in that window |
| Open another window | `ui.open_child(width, height, &title, Relation::Child)` |
| Add a menu | `MenuBar::new().menu(m::file(), entries)`, `MenuButton`, `open_context_menu`; `Event::Command` says what was chosen |
| Make a control | `impl Widget`, with `cx.repaint()`, `cx.relayout()`, `cx.set_timer(after)`, `cx.emit(event)` and `cx.open_popup(widget, anchor)` |
| Test | `Headless`; `ui.find(role, name)`, `ui.describe()`, `ui.invoke(id, action)`, `ui.input(input)`, `ui.type_text(text)`, `ui.dialog_window()` |

Rules:

- `Id<T>` is a typed, generational handle. A stale ID is ignored and getters return
  `None`. It never panics.
- All UI work happens on one thread. Other threads get a `Waker`, and
  `Event::Woken` wakes the loop. `oscar-chat-gui` already works this way through
  `notify_signal`.
- `WindowBackend::watch(channel)` adds an application channel to the wait, reported as `Event::Ready`.
- `AnyWindow` waits on several windows of one program, taking turns. `Ui::open_child` opens one related to this window, on
  the same fonts and languages. A dialog or alert needs neither: see [Dialogs](#dialogs).
- Widgets are `Box<dyn Widget>` inside the process. Applications can add their own,
  which is how the terminal and chat transcript stay custom.

```rust
trait Widget: Any {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size;
    fn arrange(&mut self, cx: &mut Cx, size: Size) {}
    fn paint(&self, cx: &mut PaintCx) {}
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled { Handled::No }
    fn semantics(&self) -> Semantics { .. }
    // And laid_out, focusable, tab_only, wants_tab, text_input, takes_commands, baseline(scale), timer, action, anchor_at, anchor_y,
    // default_role, tooltip, tooltip_at, access_key and cursor, each with a default.
}
```

A control that's hidden, or inside something hidden, takes no input: no focus, no default action
and no access letter. A stack's other pages are hidden by having no room. `Ui::set_visible` hides
any control: it isn't measured, what's beside it closes up with its gap, and it keeps its state,
such as its text and where it's scrolled to. The same goes for a
disabled control and everything inside it, which also draws disabled. When what has focus becomes
either, focus goes to the first control that can take it in what's nearest around it.

### Frame cycle

1. Drain a bounded batch of window and application events, and route input.
2. Re-measure dirty subtrees. Text widgets reuse their layout unless text or width
   changed.
3. Repaint damaged rectangles into the retained surface.
4. Present once the previous `FrameDone` has arrived. Further changes coalesce, which
   keeps today's one-frame-in-flight rule.
5. Wait until the next event or timer. Caret blink and key-repeat-like timers are
   deadlines on this wait, and an idle window does no work. Something that moves asks for
   its timer while it's painted, so it stops by itself once it isn't drawn.

### Layout

- Units are logical pixels in integers. The window has an integer `scale` (1 or 2) so
  a future high-density mode needs no API change. Vector text scales directly, and
  bitmaps supply 1x and 2x masks.
- A parent proposes a size, the child returns one, and the parent places it. The
  containers are `Row`, `Column` (`most_width` keeps its children to a line length, in the middle), `Grid`, `Scroll`, `Split`,
  `Tabs` and `Group`.
- Directions are `Start` and `End`, not left and right. The tree mirrors as a whole
  for right-to-left locales.
- Rows align on text baselines. Different scripts have very different metrics, so
  centering boxes doesn't line text up. A control says its baseline in logical pixels, whatever the scale.
- Controls size to their content. The API has no fixed-width label. Application code
  sets minimum widths and flex weights, relative to the font size where possible
  (`.min_em(20)`).
- Line height comes from a strut covering the fonts for the scripts it may hold, so a
  field doesn't jump when the first Arabic letter appears in it. Text taller than the
  strut grows the line rather than clipping it. A text field's strut covers every script that has a font, as anyone can
  type anything, and only its first line holds it, so that `TextArea::lines(2, 3)` is that many lines of what it holds.
  A list's rows cover the scripts of the user's language: Latin text in English is as compact as it can be, and every
  row in an Arabic window is one height.

### Painting

`Painter` gains a clip stack and `mask(rect, a8, color)`, and otherwise stays the same:
fill, blit, pixel. Controls are bevels, one-pixel lines and masks, so the toolkit needs
no vector renderer. The same painter already works on the CPU `Canvas` and in Vulkan.

Glyphs use grayscale coverage only, since subpixel order is unknown on the firmware
display. Hinting is vertical-only, so baselines and x-heights sit on pixel rows while
glyphs keep quarter-pixel horizontal positions. A bounded LRU glyph cache holds them,
keyed on font, glyph, size and position.

Damage rectangles start inside the client and go all the way to the screen. A present names them, and the CPU server
reads, masks, repaints and stages only those. On a U74, with the server treating every present as the whole window, it
spent 96 of a keypress's 130 ms reading, repainting and staging (`results/rv64-gpu-20261106/lat-tk2-1.log`). The GPU
server reads and masks only those too, and draws each frame whole: every frame is a flip to a VRAM surface of its own, and what's left
of a frame's cost on the CPU that follows a window's size, recording and uploading it, is about 70 us at 800x500 on the
host (`results/present-damage-20261106/`). A program that names none is read whole, as Doom and Quake are.

### Semantics

Every control reports a role, name, value, state and available actions, and the parts of it that
aren't controls themselves, such as a menu's lines, as items. There is no screen reader yet, so
the first consumer is the test suite:

```rust
let save = ui.find(Role::Button, "Save").unwrap();
ui.invoke(save.id, Action::Activate);
assert_eq!(ui.find(Role::TextField, "File name").unwrap().value, "report.txt");
```

This keeps tests independent of pixels and of layout, and means a screen reader can
later be added without touching controls. AccessKit builds for the native target and
its schema is the reference for role names, but it isn't a dependency until something
consumes it.

## Controls

**Baseline.** Each one supports keyboard use, focus display, disabled state, mirroring
and semantics.

| Control | Notes |
|---|---|
| `Label` | Wraps or truncates; optional selection |
| `Image`, `IconView` | A `Picture` scaled to fit, never enlarged, optionally clickable; an `Icon` mask in a theme color, with a `mirrors` flag for directional ones |
| `Button` | Default and cancel roles; Enter and Escape in dialogs. `Button::link` is underlined text in the link color, with the same keys. Offered less room than its label takes, it's cut at the end, and a link says the rest in a tooltip |
| `Checkbox` | Includes the mixed state; a detail line beneath the label |
| `RadioGroup` | Arrow keys move within the group; each option can have a quieter line beneath it |
| `TextField` | Single line; content type; `TextArea::secret` draws a mask per grapheme, never shapes the text, refuses copy and cut and keeps no history |
| `TextArea` | Multi-line; per-paragraph layout. Placeholder; read-only; `paste_to_program` raises `Event::Pasted` instead of inserting; `selection` and `replace`, one step to undo, in bytes |
| `NumberField` | Accepts the locale's digits and separators; stores a whole number, not a string; reads as the window does |
| `Select` | Closed list in a popup; type-ahead, folding case as the user's language does. Options can be replaced while it runs, and the choice stays by its text. Options can be disabled. Placeholder, and a width between limits |
| `Slider` | A whole number; value goes with reading direction |
| `ProgressBar` | Determinate and indeterminate, which moves only while it's drawn |
| `Scrollbar`, `Scroll` | Wheel, keyboard; on the End side. `at_most` takes only the height its child needs up to a limit, with a bar only past that. `report_scrolling` raises `Event::Scrolled` |
| `List` | Flat rows with kinds, depth, marks, trailing text, badges, colored detail and tooltips, which a program replaces whenever it likes. Keys say which row is which, so selection, scroll position and shaping follow them. Only rows that show are shaped. Type-ahead, folding case as the user's language does. Multiple selection isn't built |
| `Document` | Long read-only text in sections: styled blocks, tables, pictures, selection across them, rows, links and Copy buttons. Says where a section is and what's at the top of the view, and goes back to either. Sections can go in anywhere, come out and be renamed. A change to one section shapes only what changed. A block can have a tooltip. `most_width` keeps long lines to the middle of a wide view |
| `Menu`, `MenuBar`, `MenuButton`, context menu | Popups; items can be disabled, checked or one of several, and open submenus to the side; a bar changes by command through `Ui::update`; shortcuts displayed per locale; `&` in a label makes an access letter, which Alt opens, folding case as the user's language does |
| `RichEditor` | Styled text in blocks that the user edits, optionally on a sheet of paper. The program holds the text, and hears edits |
| `Ruler` | Inches over a page, with margin markers to drag or move from the keyboard |
| `Grid` | A form's rows and columns: columns as wide as what's in them, which line up and mirror, and rows on a baseline. A row hidden with `set_visible` takes no room |
| `Tabs`, `Group`, `Split`, `Separator` | Containers. A `TabBar` has close boxes unless it's `fixed`. `Frame` is sunken or raised. `Split` stacks or goes side by side; its bar moves by pointer or arrow keys, the program can read and set where it is, and with either child hidden the other has all the room |
| `Row::wrap` | Children flow onto more lines, as tall as that makes it at the width it's given. Mirrors |
| Tooltip | Only for controls whose meaning or text is otherwise hidden: `Widget::tooltip`. Shows after the pointer rests, is only drawn, and goes at any input. `ToolButton` has one, `Label` and `Select` can, and each `List` row can, through `Widget::tooltip_at` |
| `FileDialog` | Choosing a file to open or to save to, in a window of its own. The program reads the directories |
| `Dialog`, `Alert` | Modal to their parent window; standard button order. See [Dialogs](#dialogs) |

`TextArea` covers `TextField`
and `TextArea`; `TabBar` and `Stack` cover `Tabs`; `Frame` covers `Group`. A toolbar is a `Row` of `ToolButton`s and `Separator`s with a rule below it, and a status bar a
`Row` with a rule above it. A toolbar stays out of tab order, as what's being edited keeps the keyboard, so
everything on it must also be in a menu.

### Dialogs

Nothing waits for the user and nothing calls back. A dialog's window belongs to the window it's over, whose `Ui::wait` runs it
while the program's loop goes on serving whatever else it does. The program takes each event to `OpenDialog::handle`, which
says which button was used, if one was.

```rust
self.replacing = Alert::new(m::replace_title(), m::replace_prompt(name))
    .destructive(m::replace())
    .open(ui)
    .ok();

// With each event from `ui.wait`.
if let Some(alert) = &self.replacing
    && let Some(answer) = alert.handle(&event)
{
    self.replacing = None;
    if answer == Answer::Confirm {
        self.write(ui);
    }
}
```

An `Alert` says a message and an optional detail, in a window sized to them that wraps long text, and closes when answered. A
`Dialog` is a form: the program fills `form.window()` at `form.body()` with any controls, then opens it, sized to what's in it up
to `max_size`. It stays until `OpenDialog::close`, so that the program can read what's in it and refuse it. Its controls' events
come from the window it's over, like that window's own, and `get`, `update`, `set_enabled` and `focus` reach its controls from
there, since a handle from one window never means anything in another.

`Answer` is `Confirm`, `Cancel` or `Other(n)`. Buttons follow reading direction, ending with the one that goes ahead:

| Asked for | Buttons | Enter | Escape, close box |
|---|---|---|---|
| Nothing, or `dismiss(label)` | OK, or the label | `Confirm` | `Confirm` |
| `confirm(label)` | Cancel, label | `Confirm` | `Cancel` |
| `destructive(label)`, for what can't be undone | Cancel, label | `Cancel` | `Cancel` |
| `other(label)`, as well | label before the rest | | |

A control that has focus takes Enter first, so Tab to a button and Enter uses that button. Focus stays inside, and goes back to
the control it was on in the window underneath. What doesn't fit the limit or the screen scrolls, with the buttons still showing.
`open` fails if the window server has no room, and then nothing has been asked: don't take that for a yes. It takes a round trip
to the window server, as any window does, and no waiting on the user.

**Next, after the baseline is proven.** `Table` (sortable, resizable columns), `Tree`,
date and time fields, and an editable `Select`.

The toolkit's own strings (Cut, Copy, Paste, OK, Cancel) come from its own catalog and
follow the short, plain copy rules. It adds no decoration, status indicators or
infrastructure labels.

`Theme` changes from color constants to semantic tokens (`control_face`, `text`,
`focus`, `selection`), with metrics for bevels and spacing. There's one theme for now.

## Text

### Stack

The toolkit won't write its own shaper, bidi or segmentation, because those are the
parts that take years to get right. It wraps these crates inside `oscar-text`, and
their types don't appear in `oscar-ui`'s public API.

| Job | Crate |
|---|---|
| Layout, line breaking, bidi, caret, selection, composition | Parley 0.12 |
| Shaping | HarfRust (the maintained HarfBuzz port, used by Parley) |
| Font files, outlines, hinting | skrifa |
| Rasterization | skrifa with zeno |
| Segmentation, normalization, properties | ICU4X |

Parley is the least mature piece and is pre-1.0; its style API changed between the
versions consulted for this work. That's why it stays behind `oscar-text`, pinned by
lockfile. If it stops working out, the fallback is our own paragraph layout over
HarfRust and ICU4X, without changing `oscar-ui`.

Two things Parley doesn't provide and `oscar-text` adds: ellipsis truncation, and undo
in phase 3. `oscar-text` also guards two Parley hazards the fuzz test found: editing during
a composition panics in release builds, and word movement never returns on some bidi text
(its visual steps cycle). Any sequence of `EditOp`s is safe.

### Measured

`oscar-text` runs on dross with fonts as memory objects, soft float and the runtime's
16 MiB `linked_list_allocator`. Timings are one boot on a Mac Pro's Xeon E5-1650 v2, not
a performance claim. The corpus renders byte-identically on an ARM host with hard float,
in QEMU and on the Mac Pro, so one set of goldens covers every platform.

| Check | Result |
|---|---|
| Arabic joining and alignment, Hebrew with Latin and digits | Correct |
| Devanagari conjuncts; Thai and CJK fallback | Correct |
| Thai line breaking | Works with `complex-scripts` |
| Caret over combining marks, conjuncts, mixed directions | Correct, visual order |
| Composition, then commit | Correct |
| Native program with the stack, including dictionaries | 5 MiB |
| Short label layout | 20–81 µs |
| 1720-byte mixed paragraph, full layout / rewrap only | 2.0 ms / 66 µs |
| Glyph paint, cached | 220 ns |
| Glyph raster with hinter setup, per cache miss, ARM host | 28 µs |
| Heap with 200 live layouts and a glyph cache | 1.5 MiB of 16 MiB |

Consequences:

- **Soft float isn't a blocker.** `x86_64-unknown-none` has no SSE, so all this float
  code runs in software, at roughly 1.3–3x the hard-float cost for layout, 2–5x for
  rasterizing and 4–8x for rewrapping. Enabling SSE on that target crashes LLVM. Labels
  are cheap either way and a glyph cache absorbs raster cost, so native programs stay on
  the current target. If a real workload proves otherwise, the kernel already saves
  extended CPU state, so a hard-float native target is possible with a custom target
  spec and nightly `build-std`.
- **Cache layouts and lay out by paragraph.** Rewrapping costs about a twentieth of a
  full layout, and a keystroke in a long document should reshape only its paragraph.
- **A program's heap grows by 16 MiB arenas**, up to its memory account, and these numbers fit in
  one. Rust allocation failure aborts the process, so `TextArea` has a size limit that the
  application can adjust.

### Rules

These apply to `oscar-ui` and to anything built on it. Clippy `disallowed-methods`, in
`ui/clippy.toml`, enforces the mechanical ones in `oscar-ui` (`str::chars`, `str::to_uppercase`,
`str::to_lowercase`). An exception says why it's right.

**Encoding and offsets**

- Text is UTF-8 `&str`. Lengths and offsets are byte offsets at every API boundary.
- There are no character counts. A scalar isn't a character, and a character isn't a
  column. Anything user-perceived uses grapheme clusters from the segmenter.
- A byte offset passed in is snapped to a grapheme boundary rather than panicking.
- Length limits are in bytes, and truncation cuts at a grapheme boundary.

**Preservation**

- Stored text isn't normalized. Input stays exactly as typed or pasted. Comparison
  and search normalize or fold a temporary copy.
- Data that may not be UTF-8, such as ext4 file names, stays as bytes. A lossy string
  with U+FFFD is for display only, and actions use the original bytes.
- Multi-line paste converts CRLF and CR to LF. Single-line paste converts line breaks
  to spaces.

**Direction**

- Interface text uses the locale's direction. User content uses first-strong detection
  per paragraph unless the application says otherwise.
- Arrow keys move visually, and Backspace and Delete work on logical text.
- Selection in mixed-direction text can produce several rectangles.
- A value interpolated into a message is always wrapped in FSI…PDI, so an Arabic file
  name can't reorder the English sentence around it.

**Untrusted text**

- Control characters other than tab and newline display as a visible placeholder.
- `Text::identifier()`, for file names, user names and similar, also removes explicit
  bidi formatting characters. Otherwise a file named `photo`, U+202E, `gpj.exe` displays
  as `photoexe.jpg`. The current title check rejects Cc only, so it lets these through.
- Secret fields draw one mask per grapheme, skip shaping of the real text, disable
  composition and refuse copy.
- Heavily stacked marks and extremely long unbroken runs are clipped to their control
  and bounded in cost.

**Display**

- A missing glyph displays the font's `.notdef` box, never `?` or nothing.
- Truncation inserts `…` at a grapheme boundary, positioned for the paragraph
  direction. Start, middle and end modes exist because file paths need the middle.
- Line breaking and word selection follow the segmenter, with the dictionaries that
  Thai, Lao, Khmer and Burmese need.
- `String::to_uppercase` isn't locale-aware, so case changes go through `oscar-intl`
  (Turkish `i`), and sorting uses the collator, never byte order.

### Code views

A code view (`six/src/view.rs`, `CodeEditor`) is the one place these rules differ, for reasons of what code is and how it's edited. Each difference was measured on Noto Sans
Mono 13:

| Rule | In a code view | Why |
|---|---|---|
| First-strong direction | Every line is left to right | `// مرحبا x` keeps its `//` on the left and `x` on the right, with the Arabic right inside it. The window around it still mirrors |
| Arrow keys move visually | `h`, `l` and the arrows go through the text's order, a grapheme at a time | What Vim means by them. The caret shows where the grapheme is drawn |
| Tall text grows the line | Line height is fixed, and taller text is clipped to it | A line's place is arithmetic, which makes a long file cheap. Latin is 18 pixels, Han 19, Arabic 28 |
| Words by the segmenter | Vim's word classes for `w`, `b` and `e` | Graphemes still for `x` and `l` |
| Paste CRLF to LF | Still, and a file's own endings are kept apart from the text | Saving mustn't rewrite every line |
| Untrusted text | Bidi formatting characters show as `<202e>`, and control characters as `^G` | U+202E really reorders what's around it, the Trojan Source case. The bytes stay as they are; only the display copy changes |
| Tabs | Spaces in the display copy, with a map back | Parley draws a tab as one cell |
| Invalid UTF-8 | The file is refused, in plain words | The rope holds UTF-8 |
| Graphemes on a grid | A line of ASCII paints from a table of masks at quarter-pixel places; any other line is shaped and kept while it shows | Han is 1.625 cells, Hangul 1.5, emoji 2.12, so the grid holds only for ASCII. Virtual columns come from East Asian Width, as `j` and `k` need them |

`Widget::takes_commands` says plain keys are commands just now: on a layout that isn't Latin the control hears the letter on the key, as shortcuts already do. `PaintCx::mask` and
`TextSystem::paint_quarters` are what a control needs to keep its own masks.

### Fonts

Fonts are read-only `Memory` objects shared by every client, so one copy serves the
whole session and nothing is parsed into per-process heap. The session supervisor loads
them and delegates read handles in the bootstrap (`@file/NAME`), the mechanism that
already gives native programs read-only files. A later font service could add
discovery, but the baseline fallback list is fixed data.

| Font | Size |
|---|---|
| Noto Sans (Latin, Greek, Cyrillic) | 607 KiB |
| Noto Sans Bold, Italic and Bold Italic, for `RichLayout` | 617, 624 and 631 KiB |
| Noto Sans Arabic | 229 KiB |
| Noto Sans Devanagari | 238 KiB |
| Noto Sans Hebrew | 26 KiB |
| Noto Sans Thai | 37 KiB |
| Noto Sans CJK SC, measured as a stand-in | 15.7 MiB |
| Noto Sans CJK JP, for Japanese | 15.7 MiB |
| Noto Sans Mono, for the terminal | 582 KiB |
| Noto Sans Mono Bold, for `RichLayout` | 597 KiB |
| Noto Emoji | 1.9 MiB |
| Noto Sans Symbols 2 | 656 KiB |
| TeX Gyre Termes and Heros, for documents, four faces each | 134 to 144 KiB a face |
| IBM Plex Mono, for documents, four faces | 136 to 145 KiB a face |

- **Image size.** Development images leave out the CJK font, keeping netboot fast. CJK
  then renders as `.notdef` boxes with correct layout. Release images include it.
- **Han unification.** One code point can need different glyphs in Chinese, Japanese
  and Korean, so the text run's language must reach font selection. Parley takes a
  per-run locale, and a test confirms it selects the right regional face. Japanese is the
  first CJK language, so the JP face ships first. Other regional faces and how to package
  them haven't been measured.
- **Faces.** A program registers only the faces it uses. A bold or italic span with no such
  face draws in the regular one. Other scripts have only a regular face, so they don't show
  emphasis, and Noto Sans Mono has no italic.
- **Fallback** is per script and uses the locale. The list is data, so adding a script
  means adding a font file.
- **Emoji** are monochrome, from Noto Emoji, and take the text's color. Its ligatures draw a
  sequence (a family, a flag, a skin tone) as one glyph. Color would take a painter for skrifa's
  COLR graph or a PNG decoder for CBDT in the no-`std` text crate, a glyph cache and blit for
  RGBA, and a much larger font, for pictures that read fine without it.
- **Symbols.** Noto Sans has no arrows or box drawing, so it falls back to Noto Sans Mono, then
  Noto Emoji, then Noto Sans Symbols 2 for check marks and Mac keys. These apply to every style,
  since symbols aren't one script.
- **Immutability.** `oscar-text` hands fonts to Parley as `&[u8]`, but
  `API-DESIGN.md` notes that read-only mappings don't prove nobody else can write. The
  kernel has no sealing. Until it does, the supervisor must close every writable handle
  before delegating, and only supervisor-provided fonts are loaded.
- **Licensing.** Noto and IBM Plex are under the SIL OFL and ship with their licenses alongside the
  MIT source. TeX Gyre is under the GUST Font License, a form of the LPPL, and ships unmodified with it. The main Rust crates are MIT, Apache-2.0 or Unicode-3.0; the full
  dependency tree gets a license check in phase 1.

The kernel console and windowd's fallback title text keep the existing bitmap font.

## Internationalization

### Locale

A locale preference is an ordered list of BCP 47 tags, with `-u-` extensions for
overrides such as 24-hour time or first day of the week. The session passes it to each
program as a bootstrap value, because there's no ambient environment in the native API.
The Linux environment maps it to `LANG`. It's fixed for the life of the process, and
changing it means restarting the application. Live switching needs every string to
keep its message reference, which the baseline doesn't justify.

Services return error codes and data, never user-visible strings. The client owns the
wording in its own catalog.

### Messages

Applications never put user-visible strings in code. Each message has a stable ID, and
English is the source catalog.

```text
# locale/en.mf2
save_title = {{Save File}}
delete_files = .input {$count :number}
  .match $count
  one {{Delete {$count} file?}}
  *   {{Delete {$count} files?}}
```

```rust
ui.add(row, Label::new(m::delete_files(count)));
```

- The syntax is a subset of Unicode MessageFormat 2: variables, `:number`, `:date`, `:datetime`
  and `.match` over plural and select values. Translators and tools then use a
  standard format.
- `msgc`, a host build tool, checks catalogs and compiles each one into a flat binary
  table. It also generates the typed `m::` module from English.
- A build fails if a translation has a syntax error or uses variables the source
  message doesn't declare. A missing translation falls back through the locale chain
  to English, and the toolchain reports coverage.
- Catalogs are embedded in the binary, English so that a message is always available
  and translations because they are a few KiB each.
- The runtime is small and `no_std`: table lookup, plural and select, FSI…PDI around
  each placeholder.

Rejected: Fluent. It's a good design and its isolation behavior is the model here, but
`fluent-bundle` doesn't build for the native target because its dependencies need
`std`. Also rejected: gettext's source-string keys, since identical English in two
contexts often needs two translations, and the English text couldn't change without
invalidating them.

### Formatting and data

ICU4X supplies locale parsing and fallback, plurals, numbers, dates, collation and case
mapping. Sizes with all locales' compiled data on the native target:

| Feature | Size |
|---|---|
| Plurals, numbers and case mapping, each | about 0.05 MiB |
| Collator | 1.15 MiB |
| Dates and times, medium length, Gregorian calendar | 0.33 MiB |
| Plurals, numbers, case mapping, collator, those dates | 1.48 MiB |

A message shows a moment with `{$x :date}` or `{$x :datetime}`, given an `oscar_intl::Moment` made from
Unix time and the user's offset from UTC, which nothing on dross knows yet. Only the Gregorian calendar is
built in: all of them cost 0.88 MiB. How long ago something happened needs no data, being a plural message:
`{$minutes} minutes ago`.

Each program pays only for what it calls. `Intl::compare` took Scrawl, the one program that sorts,
through `FileDialog`, up by 1.15 MiB to 7.3 MiB. Other toolkit programs hold none of the collator's
code or data, but grew 10 to 13 KiB of 5.2 to 7.3 MiB because Cargo unifies features: `icu_collator`
turns on smallvec's `union`, which alone accounts for the growth. Programs without the toolkit didn't
change. Menus and lists fold case with `Intl::lowercase`, which took Notepad up by 38 KiB of 5.4 MiB. With text, a full-featured program is about
7 MiB before the toolkit's own code. The `complex-scripts` dictionaries, at 2.9 MiB of that, are the obvious
data to move into a shared `Memory` object if per-program size becomes a problem.

### Right-to-left

- The window's layout direction comes from the locale, and `Row`, `Grid`, `Tabs`, `Menu`
  and `Scroll` mirror.
- Icons mirror only if flagged: arrows yes, a checkmark or a clock no. `ToolButton::mirrors` does it.
- `Ruler` doesn't mirror, because a sheet of paper's margins are physical.
- `Slider` and `ProgressBar` follow reading direction, and a `NumberField` stands where the window reads from.
- A per-window flag, set from `Intl::direction`, mirrors the title tab and close box, and a popup hangs from
  its anchor's far edge.
- Custom widgets get `cx.direction()` and logical rectangles.

### Keyboard and input methods

See the protocol section. Dead keys and layouts are baseline, and Arabic is the first
non-US layout. Real CJK input methods aren't baseline, but the protocol, the text
controls and a test composer are, so one can be added without changing applications.
Until then a Japanese interface displays fully, but typing Japanese needs an input method
that doesn't exist yet.

The composer runs in the window server, after the layout, and only while the focused window's
`TextState` says its control takes composition. `core/src/composer.rs` is the test one: it turns a
few romaji syllables into kana, with Space or Enter committing and Escape cancelling. While composing,
a `TextArea` or `RichEditor` shows the text at the caret, each segment underlined, and its own text
hasn't changed: there's no `Event::Changed` and nothing to undo until the commit, which arrives as
`Text`, as typing does. A composition over a selection gives the selection back if it's cancelled.
A press in the control or focus leaving keeps what's composed, and tells the server through
`TextState`; so does a popup opening. The window losing focus commits from the server's side.

### Testing without translators

`msgc` generates two pseudo-locales from English:

- `en-XA` adds accents and lengthens each string by 40%, showing hardcoded strings,
  truncation and tight layouts.
- `ar-XB` wraps strings in right-to-left marks with mirrored text, showing layout that
  doesn't mirror.

A value keeps its own direction and plural and select structure stays, and so does `&`: an access
letter isn't accented, so a key still types it. They ship in every build, so that any program can be
run in one on dross: measured on the native target, they cost Scrawl and webb3, with the largest
catalogs, 9 and 8 KiB of 6.2 and 7.3 MiB, and the other toolkit programs 1 to 3 KiB. `Intl::new(&["en-XA"])`
selects one.

Every control's golden images are captured in `en`, `en-XA` and `ar-XB`, and the form window's in
real Arabic and Japanese, so this stays tested while few real translations exist.

## Window protocol changes

The current OSCR `VERSION` is 3. It retains its own framing, separate from the
32-byte shared service schema in `API-DESIGN.md`; there is no cross-version
negotiation. Build windowd, launcher, keyboard and every native/Linux client
together. Version3 adds revisioned EditorState/TextEdit/TextReply and trusted
keyboard sessions; [TOUCH.md](TOUCH.md) documents their ownership and bounds.
The controls below use backend traits rather than direct windowd calls.

| Change | Needed by | Detail |
|---|---|---|
| Resize | `Split`, any real app | Done. `SetResizable` allows it. The user drags an edge; the server sends `Configure(generation, size)` with a new surface, and the window takes the size with `PresentConfigured(generation)`, the client's first frame of it. The server makes one offer at a time, so a slow client sees fewer sizes, never a partial frame |
| More windows | Spelling and the like | Done. `Message::Connect`, with a channel, makes a new connection for another window of the program, which can open centered over the one asking: `WindowBackend::open_another` |
| Related windows | `Dialog`, `Alert`, `FileDialog`, tools | Done. `Message::ConnectChild { modal, over }`, with a channel, makes a new connection whose windows are children of the window it names. The server checks that the sender owns that window, and no other message makes a relation, so a client can't relate another's windows, and a child is always newer than its parent, so there's no cycle. A child stays above its parent, the family comes forward together, and a child closes with its parent, or the parent's client. With a modal child the parent hears no input: a press on it brings the child forward. A press under way when one opens still finishes. Children open centered over the parent unless `over` is false, on the screen, and one too large for the screen is made smaller. `Relation` in the toolkit |
| Popups | `Menu`, `Select` | Done. See below |
| Keys | All text input, shortcuts | Done. `Key { usage, logical, state: press/repeat/release, mods }`, with Super, Caps Lock, Insert, the menu key, F1 to F24, the keypad and the mouse's back and forward buttons. A seat sends `SeatKey { usage, state, modifiers }` and the window server makes it into `Key`. A control or a program hears a press or a repeat, `Cx::key_repeat` or `Ui::key_repeat` says which, and nothing hears a release yet, so nothing fires twice. Keys no control wants, shortcuts and function keys included, reach `Event::UnhandledKey`, past a `TextArea` too |
| Text | All text input | Done. `Text { utf8 }` commits, right after the `Key` that typed it. One key can produce several scalars, or none. A plain character's `Key` goes no further than a popup or the access letters, and a popup that took it eats its text |
| Composition | `TextField`, `TextArea` | Done. `Preedit { utf8, cursor, segments }`. Client sends `TextState { enabled, content_type, caret_rect }`, physical pixels on the window, through `Widget::text_input`. Password and number types are hints to the input method, and the test composer doesn't compose them |
| Pointer | `List`, `Scroll`, context menus | Part done. The other button: usbd sends `SecondaryPress` on its press and the menu key's release when it is let go, which a window that asks hears as `SecondaryRelease` wherever the pointer is. The press goes to the window under the pointer, raising it, then to the control there and what's around it. Wheel done: usbd reads a mouse's report descriptor (`core/src/hid.rs`) and uses its report format, or the boot format if it can't describe it. The wheel goes to the window under the pointer, then to the control there and what's around it. Enter and leave are to come |
| Cursor | `TextField`, `Split` | Done. `SetCursor` names a shape, arrow, I-beam, hand, a resize or none (hidden), and the server draws it over that window's content, a popup's surface as much as a window. `Widget::cursor` says which, and `Ui` follows the pointer and sends changes |
| Titles | All windows | Done. See below |
| Clipboard | Text controls | Done. See below |
| Scale, direction | Layout, mirroring | Direction done: `SetDirection`, which `Ui::open` sends in a right-to-left language. `Configure` is to carry `scale` |
| Budgets | Large windows | Done. The only limit on a window's pixels is its server's total, 8 Mi on either server. Surfaces are `Memory` outside the native 16 MiB heap; charging them to the client's account can follow |
| Damage | Anything that changes a little at a time | Done. `PresentShared { damage }` carries at most `MAX_PRESENT_DAMAGE` rectangles in the window's pixels, and none means all of it. The server clips each to the window, and reads and repaints only those. It reads the whole window for a window's first frame, and for rectangles that together name as many pixels as it has, however they overlap, so a present never reads more than a whole frame. A client writing outside its rectangles keeps showing its old pixels, in its own window. More than the bound is `Malformed`, so `Window` names none instead. `PresentConfigured` is always whole: its surface is new. Popups the same |
| Connections | Launching apps | Done. A launcher holding the program images hands windowd new connections over a private channel (`launcher/`). A session capability through the service directory can follow |

**Keyboard layouts** belong to a small data-driven layer between seat and windowd: per-layout
tables by modifier level, and dead-key sequences, in `core/src/keyboard.rs` and `layouts.rs`. Adding
a layout means adding a table there. Every seat reports physical usages only: usbd, virtiod, the
serial seat, and the host. The `layout` bootstrap value names the session's layouts, separated by
commas: `us` by default, `us-intl`, `ar` and `test-composer`. Super-Shift-Space goes on to the next.
Caps Lock and Num Lock live here, so their lights on the keyboard don't follow them yet.
Shortcuts match the logical key, then fall back to the
Latin layer of the same physical key, so Super-C still works on a Russian layout.

**Titles.** Windowd draws decorations, but it shouldn't contain the text stack: it has no
automatic restart, so a shaper panic there would end the session, and it would add
several MiB to the most privileged GUI process. Instead `Ui::set_title` renders the title
and sends an A8 mask of at most 2048x19, along with the UTF-8 string, which the server
uses for window lists and tests. The server only blits the mask. A client that sends no
mask, like Doom, gets the bitmap font with a `.notdef` box for what it doesn't cover.
The mask could say anything, but so can a title. The title limit is 256
bytes, since 80 bytes is only about 26 CJK characters. Only the toolkit can draw a title, so
`WindowBackend` opens its window with none and `Ui::open` sends it, and the window never shows a wrong one.
Any text will do: isolation marks stay out of the string, and what's too long is cut between graphemes.

**Popups.** A popup is a window of its own for the server, on its parent's connection. That keeps its input in
order with the window's, ends it with the program, and costs no connection. For the program it's one more control in
the same tree, in one of two places:

- With a surface of its own, it's painted there, against the face color. Its rectangle is where the server put it
  relative to the window, which may be outside it, so its damage and input are in window coordinates like any
  control's: `popup::PopupClient` adds the placement to what the server sends.
- With none, it's painted into the window, as it is for a backend with no popups (`Headless`, by default), and for
  one the server refused: the answer comes back as `PopupRefused`, and nothing else changes for controls.

The client asks with the size it wants, and the server answers with the placement, so a menu opens after one round
trip, during which the keyboard already works it. The server flips and clamps it to the screen, and cuts it down if it
must, leaving 16 pixels across and down. A menu scrolls what's cut, and asks once more, without new input, to
have room for its scrollbar.

A menu opening another reopens as one popup covering them both, through the same path: the placement says where a popup
can go, so that it opens a submenu on the screen, and the new popup shows the old one's pixels until its first frame.
What it leaves out of its rectangle shows the window as it is under there, and past the window's edge the face color.

The rules are in `core/src/server.rs`. A popup opens only on a focused window that has had a key or a press on its content
since it last opened one, and it may only replace itself otherwise, so a program can't put one up by itself or from the
background. Its anchor is kept inside the parent, so it can't appear anywhere else. There's at most one on the screen. It
never has focus, so the keyboard stays with its parent, it takes nothing from another program, and it hears the
pointer only over it or while it holds a press. A press outside closes it and on its parent goes no further; anywhere else it
also does what it would have. It closes when focus moves, and with its parent or program. A popup is a child of its window for the family's sake, and works on a modal dialog as on any window. A window under a modal child never has focus, so it can't open one, and a modal child opening closes any there is. It's charged as a
window is, and over budget it's refused. A press that closed it allows no new one, so the user always wins.

**Clipboard.** Windowd holds what was last copied. Copy sends the text as `Memory`, which
windowd copies, so the sender can't change it later. A paste answers only the focused
window, once for each key or press from the user since it last pasted, so a background
program can't read the clipboard or watch it. The answer comes later as a `Paste` event to
the control that asked. UTF-8 text is the baseline; other types can follow.

## Primary shortcut modifier

Super (the Command key on Apple keyboards, the same HID usage as the Windows key) is
the primary modifier: Super-C, Super-V, Super-S. This follows NeXTSTEP and classic Mac
OS. It leaves Ctrl for the terminal, which must pass Ctrl-C through, and Alt for layouts
that use it as a level modifier. It also means one shortcut set works in the terminal
and everywhere else. Text controls also accept Ctrl-C, Ctrl-V, Ctrl-X, Ctrl-A and
Ctrl-Z, because this is what PC keyboards teach, except where the widget is a terminal.
Ctrl moves the caret by words. Alt with an arrow, Home or End is left for the program, as Back and
Forward are in a browser.

## Testing

| Layer | Method |
|---|---|
| Logic | Headless backend with a fixed clock and fonts, driving controls through semantics |
| Rendering | Golden images on the host, per control, with its states side by side, at each scale and in each locale, compared by hash; an alert or a dialog in its own window. `ui-gallery/tests/golden.rs` says how to add a control, and `UPDATE_GOLDENS=1 cargo test -p oscar-ui-gallery --test golden` accepts a change. Every run leaves its pictures in `target/ui-actual` to compare |
| Text corpus | Scripts above plus Unicode's own samples: bidi, combining, ZWJ, stacked marks, long runs |
| Robustness | Fuzz the editor and layout with random scalars and edits: no panic, offsets valid, cost bounded. Add to `stability/run.py` next to the planned terminal fuzzing |
| Protocol | Malformed OSCR packets, in `core/tests/desktop.rs`; Rust-to-C and C-to-Rust exchanges, per `API-DESIGN.md`, once there are C bindings |
| Hardware | Same golden corpus in QEMU and on a Mac Pro; keystroke-to-present latency and sustained CPU use, recorded with source and clocks per `gpu/HARDWARE.md` |

Performance options need an end-to-end measurement before they're kept, as for the rest
of the project.

## Plan

Each phase ends in something usable and removes what it replaces.

| Phase | Deliverable | Done when |
|---|---|---|
| 1. Text | `oscar-text`, fonts as `Memory`, glyph cache, `.notdef`; skrifa with zeno chosen over swash | Done 2026-11-03. Corpus goldens, including Arabic and Japanese, match on host, QEMU and Mac Pro; Japanese selects the JP face; layout fuzz is clean; numbers above measured on dross |
| 2. Core | `oscar-ui` tree, layout, painter, events, semantics, theme; message catalogs; `Label`, `Button`, `Row`, `Column`, `Frame`, `Scroll`, `TextArea` on the existing key events | Done 2026-11-03. `oscar-chat-gui`'s window ported, with mixed-script chat rendering correctly; goldens match on host, QEMU and Mac Pro; `chars().count()` gone from it |
| 3. Input | OSCR keys, text, composition, pointer, clipboard; layouts and dead keys; undo in `TextArea` | Done on the host and in QEMU through the USB seat (`ui-gallery/tests/input.rs`, `ui-native/test-qemu.py --keyboard`), with boot-attached hub support now implemented; current physical OSCR3 touch/keyboard acceptance is separate |
| 4. Windows | Resize, popups, cursors, budgets, title masks, connections | Built, with related and modal windows, and tested in QEMU on the CPU server. Done when popups, cursors and title masks work on hardware |
| 5. Intl | `oscar-intl`, `msgc`, pseudo-locales, RTL mirroring, windowd direction flag | Part done: catalogs, plurals, numbers, dates, sorting, case mapping, pseudo-locales, goldens of the controls that exist in `en-XA` and `ar-XB`, their mirroring and the direction flag. Done when there are Arabic and Japanese catalogs, and the chat window is localized in both |
| 6. Baseline complete | Remaining controls; Trash and the terminal chrome ported; `ui.rs` deleted | Part done: the baseline's controls are built, Trash and the terminal chrome are on the toolkit (`trash/`), and `ui.rs` is gone. One program uses every control (`oscar-controls`, from `ui-gallery/src/controls.rs`), driven by tests on the host (`ui-gallery/tests/every_control.rs`) and in QEMU (`ui-native/test-qemu.py --controls`). Done when that's run on hardware |

From phase 2 on, toolkit and ported applications take strings only through the catalog
mechanism, even before translations exist. Phase 5 adds formats and locales, not a
sweep through every label.

The terminal's grid is separate from this layout. It needs East Asian width, combining
marks in cells and a monospace font, and it gets those through `oscar-text` as its own
follow-up. It isn't part of the baseline.

## Open questions

1. **Sealed memory.** Whether to add a kernel seal for font and catalog `Memory`, or rely
   on the supervisor closing writable handles for now.
