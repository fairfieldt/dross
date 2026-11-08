# Touch shell and virtual keyboard

Oscar keeps its NeXT charcoal title bars, BeOS yellow active tab, gray beveled controls and slate tray. Touch changes placement, navigation and input behavior. This document describes the implemented API and its limits as of 2026-11-07.
See [source and acceptance boundaries](../STATUS.md) for profile-specific evidence and limits.

## Screen geometry

| Target | Native framebuffer | Scale | Compositor units | Keyboard |
| --- | --- | --- | --- | --- |
| OnePlus 6T portrait | 1080 × 2340 | 3 | 360 × 780 | Unified, 260 high |
| OnePlus 6T landscape | 2340 × 1080 | 3 | 780 × 360 | Split, 170 high |
| Steam Deck LCD landscape | 1280 × 800 | 1 | 1280 × 800 | Split, 320 high |
| Steam Deck LCD portrait | 800 × 1280 | 1 | 800 × 1280 | Unified, 320 high |

The 6T starts at the agreed 3× scale. The CPU compositor expands logical pixels, including glyphs, and transforms seat coordinates once. This preserves native framebuffer size; host-window zoom is independent. Glyphs are not rendered directly at physical density. The Deck uses its existing landscape scanout rotation and scale 1. Apps work with configured dimensions, not device names.

The [QEMU profile](../aarch64/PHONE.md) exercises all four geometries. It emulates a virt machine, not a Snapdragon or Van Gogh. Orientation is selected at boot; live rotation, sensor policy, cutout/rounded-corner safe areas and physical density calibration are not implemented.

## Mobile shell

A bootstrap-provisioned input service plus `%mobile=1` selects the touch shell. One focused app fills the available screen; shared-surface apps receive normal generation-tagged `Configure` messages. Desktop dragging and resizing are disabled in this mode. Ordinary desktop sessions retain their window placement.

The bottom 48 compositor units contain Home, Search and Keys. Home shows the live windows in recent stacking order; tapping a row switches without restarting or discarding documents. Pull down on Home or tap Search to open the existing launcher with its query focused. Cmd-Space and the Deck's Steam button use the same launcher. A drag that starts in the bottom navigation strip can return Home; app-content drags stay with the app. This deliberately uses visible controls before adding a larger gesture vocabulary.

The launcher identifies a running app by its provisioned program identity, not its changing window title. Selecting that program activates its existing window. If none exists, it creates a connection and starts the program. The private launcher channel adds `ACTV` plus UTF-8 program name (reply `ACTV` plus one boolean byte) and `APPC` plus program name with the new channel capability. Existing generic/centered connections still work. Rebuild launcher and server together.

Home preserves processes; it is not a suspension or process-eviction policy. The recent-window list has no card thumbnails, scrolling, close controls or split-view presentation yet. Games can use Home/Search; immersive navigation reveal, app-owned dialogs, dock/undock transitions and a universal Back contract need separate design and testing. Apple documents the familiar [pull-down search interaction](https://support.apple.com/en-us/118232); Oscar confines it to Home so it cannot consume app scrolling.

## App API

`oscar_desktop::input` (also exported as `oscar_ui::input`) contains the actual SDK types. Standard `TextArea`, `RichEditor` and `TerminalView` publish focused input state automatically. A custom widget implements `Widget::text_snapshot()` and overrides `Widget::edit_text_input` for positional editing and validation; the default adapter sends semantic Commit/Action through existing widget events; custom backends implement `set_text_input`, `reply_text_input` and `show_input_panel`.

```rust
TextArea::lines(4, 4).input_options(InputOptions {
    action: EnterAction::Send,
    multiline: true,
    ..Default::default()
});
```

`InputOptions` separates purpose, Return action, privacy, multiline, literal mode and action availability:

- `Purpose`: Text, Email, Url, Number, Phone, Code, Terminal. Email/URL expose a useful extra character; numbers/phone start on numeric symbols; Code/Terminal add the utility row. Purpose is not validation.
- `EnterAction`: Newline, Done, Next, Search, Send, Go. Newline inserts text; the other actions submit to the app, except Next, which commits preedit and advances to the next text widget. Disabled actions do nothing. Shift-Return inserts a newline in multiline fields.
- `Privacy`: Normal, Private, Secret. The service has no learning, persistence, network or prediction in any mode. Secret additionally suppresses surrounding text, selection positions, copy/cut and plaintext semantic values; the widget draws grapheme masks instead of the underlying glyphs. The trusted service necessarily sees characters the user enters.
- `literal`: requests no transformations. The initial keyboard performs no automatic correction, capitalization or smart punctuation in any mode. Launcher, code and terminals explicitly request literal input.

The separation follows Apple's [UITextInputTraits](https://developer.apple.com/documentation/uikit/uitextinputtraits): keyboard purpose, Return behavior, secure entry and corrections are independent concerns. Autofill content types, language hints, locale number formats and language switching should be added with the services that use them, rather than as dormant switches.

## Focused editing protocol

OSCR is **version 3**. The current physical keyboard layouts, key press/repeat/release messages, native `TextState` hint, composition and popup/dialog APIs remain intact. The revisioned virtual-keyboard snapshot uses the distinct `EditorState` message. There is no cross-version negotiation: rebuild the server and all clients, including games and Linux adapters, as a unit. The on-disk launcher catalog already uses the protocol version directory.

| Message | Direction | Meaning |
| --- | --- | --- |
| `EditorState(Option<TextState>)` | App → server | Publish or revoke the focused widget |
| `InputContext { session, state }` | Server → keyboard | Current revocable target and bounded snapshot |
| `TextEdit(TextEdit)` | Keyboard → server → app | One ordered operation against a widget/revision |
| `TextReply(TextReply)` | App → server → keyboard | Accepted/rejected plus authoritative state |
| `PanelVisible(bool)` | Keyboard or focused app → server | Show/hide request |

`TextState` contains `widget: u64`, `revision: u64`, `options`, UTF-8 `context`, `anchor`/`focus` byte offsets, a caret rectangle in window-content compositor units, and `complete`. The maximum context is `MAX_TEXT` (4096 bytes). The initial adapters publish the whole document when it fits; larger or non-text rich documents publish no context and `complete=false`. Semantic Commit and keys still work. Secret always publishes empty context and zero positions. There is no surrounding-text query or arbitrary document-reading capability.

The server owns one seat session, bound to the focused window and app-local widget generation. Only the focused owner can publish state/replies. Only the bootstrap client named `client/keyboard` can issue edits or create the input surface. The panel is separate from the app window stack and never receives app focus. An ordinary client cannot acquire this authority with a title or packet. Window/field changes mint a new session and revoke held contacts. Sequence numbers reject duplicate/old operations; the toolkit checks widget generation and expected revision again before dispatch.

`EditCommand` supports Commit, Replace, Preedit, Finish, Cancel, Select, Key and Action. Replace/Select use UTF-8 byte positions in the advertised snapshot, not document-global positions or grapheme indices. Invalid UTF-8 boundaries and lengths are rejected; ordinary caret movement/deletion remains grapheme-aware. Revisions advance for accepted transient changes as well as document changes.

The keyboard keeps at most one unacknowledged edit and 64 queued semantic intents. A stale-revision rejection may retry a Commit or Key using the authoritative revision; it never replays an Action or a positional operation. Session changes drop the old queue. An app that does not reply within two seconds blocks further submission until a reply/new session; no speculative document copy lives in the keyboard. Payloads are not logged.

`TextArea` keeps its original committed snapshot and selection during preedit. Updates alter only marked display; `text()` and app notifications exclude unfinished composition. Finish commits once with one undo step; Cancel restores the original selection, including direction. `RichEditor` keeps preedit outside the app-owned block model and emits its usual `RichEdit` on commit. Its preedit reuses the current toolkit’s inline composition and rewrap; there is no candidate-placement API. While rich preedit is active, a key/action first finishes composition; an IME should await Finish and the app model update before issuing a subsequent navigation or submission action. The wire protocol can support another trusted language engine without changing app ownership.

Android's [IME lifecycle](https://developer.android.com/develop/ui/views/touch-and-input/creating-input-method) motivates a system service with focused editor sessions. Its [InputConnection](https://developer.android.com/reference/android/view/inputmethod/InputConnection) separates committed text, composition, surrounding context, selection and actions. Oscar uses explicit revisions and bounded snapshots to handle asynchronous app edits and focus races.

## Keyboard interaction

Portrait uses a unified QWERTY arrangement; landscape splits into thumb clusters with a non-typing center gap and two Space keys. The utility row (Esc, Tab, Ctrl, Alt, Cmd and arrows) appears only for Code/Terminal. Symbol pages cover ASCII punctuation. Labels show the action advertised by the field.

Each key highlights on down, commits on release, follows slide correction and cancels outside. Separate contacts support held Shift/Ctrl plus a second thumb. Shift can latch for one character or double-tap for Caps Lock. Holding Latin vowels and a few consonants produces a basic accented form; this is not an accent-selection palette or a language engine. Erase/arrows repeat after 500 ms, every 50 ms, and stop on release/cancel/focus loss.

Drivers send `TouchFrame { device, time, contacts[16], count, cancel }`: a full active-contact snapshot. The compositor derives Down/Move/Up/Cancel, captures each keyboard contact independently and maps one app contact to the existing pointer API. Cancel clears widget capture without activating buttons. Virtio supports MT slots/tracking IDs; the Deck HID decoder retains every contact in a completed scan and rotates coordinates once. Pending full frames coalesce under backpressure; release barriers prevent Deck releases from being overtaken, and power reset emits an explicit cancel. The native client queue coalesces motion per contact and retains final releases/cancels when a reader stalls; release coordinates finish slide correction even if the last motion was coalesced. This is not app-level pinch/zoom or multi-touch scrolling yet.

TerminalView sends UTF-8 commits directly to the PTY; keys retain normal terminal escape/control encoding. The current native terminal uses the same SDK TerminalView adapter and resizes with its shared surface. Terminal scrollback is never exposed as editable surrounding text.

## Usable area and visibility

The dock reserves its entire bottom band, including the split gap, plus navigation. Managed app bounds already exclude these reservations; apps must not subtract them again. Normal Configure generations protect surface swaps from stale frames. The toolkit reveals the focused caret through scroll ancestors after layout. The keyboard appears for a newly focused editable target. Native menus suspend the editor target while retaining the dock reservation, so opening a popup cannot resize away its own parent. Hide preserves editor focus and is remembered per live field; tap the field or Keys to reopen. Moving through Home/launcher does not silently forget that dismissal.

The first version uses immediate layout changes, a fixed dock and one reservation; it does not expose arbitrary overlay regions or floating placement. Android's [keyboard insets](https://developer.android.com/develop/ui/views/layout/sw-keyboard), Apple's [keyboard layout guide](https://developer.apple.com/documentation/uikit/adjusting-your-layout-with-keyboard-layout-guide) and the [W3C VirtualKeyboard working draft](https://www.w3.org/TR/virtual-keyboard/) support keeping keyboard geometry distinct from ordinary app layout. Overlay placement, animated insets and live orientation/contact synchronization
are unsupported; no dormant options for them are shipped.

## Integration and acceptance

The [phone runner](../aarch64/PHONE.md) provisions the service for both devices. Deck `build-desktop.py` builds/packages the keyboard for interactive boots and adds the trusted channel and mobile policy; its existing bounded `--check` boot/recovery path is unchanged. Generic `build.sh` and desktop `tools/ship.py` include the keyboard binary. Desktop machine profiles do not enable mobile policy automatically. `oscar/desktop-touch.conf` shows the minimal service wiring.

Tests cover all four key geometries, overlapping Shift, slide/cancel/repeat, symbol coverage, protocol ownership/duplicates/staleness, composition undo, UTF-8 and grapheme deletion, Next, password state/pixels/semantics/clipboard, native terminal bytes and contact cancellation. QEMU `--check` types through the real virtio multitouch driver into real widgets, tests focus revocation while a key is held, hides/reopens the panel, searches from Home and starts/activates Notepad without duplicating it. It saves native-resolution screenshots, serial logs, binary hashes and source snapshots under `results/`.

Physical Deck acceptance requires its exclusive gpuq controller reservation and
[established recovery path](../stability/HARDWARE.md). Physical OSCR3 touch/keyboard
acceptance remains pending. The optional D700/Deck hardware-cursor candidate has a separate human
visual gate; it is not included in the documented profiles. QEMU does not establish thumb reach, typing accuracy, input-to-photon latency, GPU scanout behavior or post-suspend physical touch. Phone hardware, notch masks and live rotation still need acceptance. Screen-reader touch exploration/announcements, controller key navigation, localized labels, additional layouts, candidate UI, prediction, swipe typing, dictation, autofill, haptics and third-party keyboard installation remain subsequent work. No untested feature switches for these are shipped.
