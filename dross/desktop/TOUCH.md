# Touch shell and virtual keyboard

Oscar keeps its NeXT charcoal title bars, BeOS yellow active tab, gray beveled controls and slate tray. Touch changes placement, navigation and input behavior. This document describes the implemented API and its limits as of 2026-11-07.
See [source and acceptance boundaries](../STATUS.md) for profile-specific evidence and limits.

## Screen geometry

| Target | Native framebuffer | Scale | Compositor units | Keyboard |
| --- | --- | --- | --- | --- |
| OnePlus 6T portrait | 1080 × 2340 | 3 | 360 × 780 | Unified, 184 high |
| OnePlus 6 portrait | 1080 × 2280 | 3 | 360 × 760 | Unified, 184 high |
| OnePlus 6T landscape | 2340 × 1080 | 3 | 780 × 360 | Split, 140 high |
| Steam Deck LCD landscape | 1280 × 800 | 1 | 1280 × 800 | Split, 320 high |
| Steam Deck LCD portrait | 800 × 1280 | 1 | 800 × 1280 | Unified, 320 high |

The 6T starts at the agreed 3× scale. The CPU compositor expands logical pixels, including glyphs, and transforms seat coordinates once. This preserves native framebuffer size; host-window zoom is independent. Glyphs are not rendered directly at physical density. The Deck uses its existing landscape scanout rotation and scale 1. Apps work with configured dimensions, not device names.

The [QEMU profile](../aarch64/PHONE.md) exercises all five geometries. It emulates a virt machine, not a Snapdragon or Van Gogh. Orientation is selected at boot; live rotation, sensor policy and physical density calibration are not implemented. The safe area is the portrait one below.

## Status bar and safe area

In the touch shell the window server draws a status bar across the top of the screen, over every app: the time in a recessed well at the left, then Wi-Fi bars and the battery with its percentage at the right. Apps are placed below it and `work_size` excludes it, so an app must not subtract it again. A press that begins on the bar reaches nothing. On a screen under 500 units high, a phone on its side, the bar gives its room to the app while the keyboard is up. There is nothing to pull down from it and no other indicators.

`%cutout=WIDTHxHEIGHT` on the session gives the camera's cutout in panel pixels, centered on the top edge. The bar is as high as the cutout, and at least 32 units, and its parts stay either side of it and 18 units clear of each edge for the panel's rounded corners. The navigation strip's buttons keep the same 18 units. `phone.py` uses 150 × 96 for the 6T's teardrop and 330 × 126 for the OnePlus 6's notch, with corners of radius 100; these are estimates from published dimensions and need measuring on the panels. A cutout on a side edge (landscape) has no layout: the profile passes none and the bar is 32 units.

The values come through `oscar_desktop::status::StatusSource`, which the server asks once a frame (`Server::poll_status`) and repaints from only on a change:

```rust
pub trait StatusSource {
    fn wall_time(&mut self) -> Option<u64>;   // seconds, as set_wall_time takes them
    fn wifi(&mut self) -> Option<Wifi>;       // Off, or Connected(0..=4 bars)
    fn battery(&mut self) -> Option<Battery>; // percent, charging
}
```

`None` leaves that part out; the bar never shows a value it wasn't given. windowd's source is the boot's wall clock plus fixed `%wifi=off|0..4` and `%battery=PERCENT[+]` values, which the QEMU profile sets because it has no radio or battery. A phone replaces those two with answers from its WLAN and battery services. The time is UTC: there is no time zone setting yet.

## Mobile shell

A bootstrap-provisioned input service plus `%mobile=1` selects the touch shell. One focused app fills the available screen; shared-surface apps receive normal generation-tagged `Configure` messages. Desktop dragging and resizing are disabled in this mode. Ordinary desktop sessions retain their window placement.

With the keyboard hidden, the bottom 48 compositor units contain Home, Search and Keys, each a raised button. Home has a search field, two tabs and what the tab shows. Apps is a grid of the launcher's programs, an icon tile and a name each; a tap starts the program, or brings it forward if it is running. Running lists the live windows in recent stacking order; tapping a row switches without restarting or discarding documents. Programs that don't fit one page get Back and Forward buttons under the grid. Pull down anywhere on Home, tap its field or tap Search to open the existing launcher with its query focused. The shell returns to Home when the last window closes. The phone starts at its Lock Screen.

Home's targets are at least 44 units (132 panel pixels, about 8.5 mm on these panels): a grid cell is 112 × 104 with a 56-unit tile. With `%touch=1` the launcher's field and result rows are 44 high too. Other toolkit controls keep their desktop sizes. No pointer is drawn after a touch; one returns when a mouse or tablet moves.

The launcher is the one registry. It sends its list over the private launcher channel as `APPS` plus a line for each program, `COMMAND<tab>NAME`, at start and at each opening, so Home shows exactly what a search finds; the server sends `OPEN` plus a command for a tap, and the launcher starts or activates it as it does a search result. The server holds at most 64. Icons are 16 × 16 pictures in `core/src/server_home.rs` chosen by command; a command without one gets a plain window. Cmd-Space and the Deck's Steam button use the same launcher. A drag that starts in the bottom navigation strip can return Home; app-content drags stay with the app. A swipe up followed by a pause opens Running. A horizontal swipe along the bottom switches apps. A swipe across the app grid turns the page. A rightward swipe beginning at the leading screen edge sends Back, which Browser and Settings handle. A vertical drag at that edge stays with the app.

The launcher identifies a running app by its provisioned program identity, not its changing window title. Selecting that program activates its existing window. If none exists, it creates a connection and starts the program. The private launcher channel adds `ACTV` plus UTF-8 program name (reply `ACTV` plus one boolean byte) and `APPC` plus program name with the new channel capability. Existing generic/centered connections still work. Rebuild launcher and server together.

Home preserves processes; it is not a suspension or process-eviction policy. The Running list scrolls vertically and its × requests the app’s normal close action. Home lists apps in launcher order. Games can use Home/Search; immersive navigation reveal, app-owned dialogs, dock/undock transitions and a universal Back contract need separate design and testing. Apple documents the familiar [pull-down search interaction](https://support.apple.com/en-us/118232); Oscar confines it to Home so it cannot consume app scrolling.

## Phone Lock Screen and gestures

The side button blanks the screen and locks the session. A tap on the dark screen or another side-button press wakes it. The Lock Screen shows local date and time. Swipe up from its lower half or select Unlock. If a six-digit passcode is set, enter it to return to the previous app. The phone waits for the private store to answer before offering unlock or initial passcode setup. The active session locks after two idle minutes. A glance or unfinished entry goes dark after 30 seconds.

The touch shell reserves the bottom edge for Home and app switching, the left edge for Back, and pull-down inside Home for search. The visible controls offer another way to reach Home, Search, Running, and the app pages. These follow the platform patterns in [Apple’s gesture guidance](https://developer.apple.com/design/human-interface-guidelines/gestures), [the iPhone app-switching guide](https://support.apple.com/guide/iphone/iph1a1f981ad/ios), and [Android system navigation](https://developer.android.com/design/ui/mobile/guides/foundations/system-bars). Maps and photo previews support two-finger pinch to zoom around the midpoint. Photos also support double-tap to zoom in or return to Fit, dragging to pan, and visible zoom buttons. The shell cancels the original drag when it recognizes the pinch and waits for both fingers to lift before accepting another tap.

Three fingers in a focused text editor support left/right swipes for Undo/Redo, a closing pinch for Copy, a second closing pinch for Cut, and an opening pinch for Paste. A pinch preserves the existing selection. The shell keeps the keyboard, the screen edges and secret fields out of these shortcuts. Maps uses its own two-finger pinch. There is no system-wide rotation gesture, edge gesture for Control Center or hardware-backed haptic feedback. This follows the [iPhone text editing gestures](https://support.apple.com/guide/iphone/select-edit-and-move-text-iph1a9cae52c/ios). Physical-device reach and timing remain to be measured.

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

On phones the typing strip is 24 units tall. Its down mark hides the panel, and a swipe up returns Home. A Code or Terminal field adds a 34-unit utility row. Number and Phone fields use a four-column pad. Portrait uses a unified QWERTY arrangement; landscape splits into thumb clusters with a non-typing center gap and two Space keys. The utility row (Esc, Tab, Ctrl, Alt, Cmd and arrows) appears only for Code/Terminal. Symbol pages cover ASCII punctuation. Labels show the action advertised by the field.

Each key highlights on down, commits on release, follows slide correction and cancels outside. Separate contacts support held Shift/Ctrl plus a second thumb. Shift can latch for one character or double-tap for Caps Lock. Holding Latin vowels and a few consonants produces a basic accented form; this is not an accent-selection palette or a language engine. Erase/arrows repeat after 500 ms, every 50 ms, and stop on release/cancel/focus loss.

Drivers send `TouchFrame { device, time, contacts[16], count, cancel }`: a full active-contact snapshot. The compositor derives Down/Move/Up/Cancel, captures each keyboard contact independently and maps one app contact to the existing pointer API. Cancel clears widget capture without activating buttons. Virtio supports MT slots/tracking IDs; the Deck HID decoder retains every contact in a completed scan and rotates coordinates once. Pending full frames coalesce under backpressure; release barriers prevent Deck releases from being overtaken, and power reset emits an explicit cancel. The native client queue coalesces motion per contact and retains final releases/cancels when a reader stalls; release coordinates finish slide correction even if the last motion was coalesced. On mobile, a focused window can opt in to receive discrete pinch zoom steps at the midpoint of two contacts.

TerminalView sends UTF-8 commits directly to the PTY; keys retain normal terminal escape/control encoding. The current native terminal uses the same SDK TerminalView adapter and resizes with its shared surface. Terminal scrollback is never exposed as editable surrounding text.

## Usable area and visibility

The dock reserves its entire bottom band, including the split gap, plus navigation. Managed app bounds already exclude these reservations; apps must not subtract them again. Normal Configure generations protect surface swaps from stale frames. The toolkit reveals the focused caret through scroll ancestors after layout. The keyboard appears for a newly focused editable target. Native menus suspend the editor target while retaining the dock reservation, so opening a popup cannot resize away its own parent. Hide preserves editor focus and is remembered per live field; tap the field or Keys to reopen. Moving through Home/launcher does not silently forget that dismissal.

The first version uses immediate layout changes, a fixed dock and one reservation; it does not expose arbitrary overlay regions or floating placement. Android's [keyboard insets](https://developer.android.com/develop/ui/views/layout/sw-keyboard), Apple's [keyboard layout guide](https://developer.apple.com/documentation/uikit/adjusting-your-layout-with-keyboard-layout-guide) and the [W3C VirtualKeyboard working draft](https://www.w3.org/TR/virtual-keyboard/) support keeping keyboard geometry distinct from ordinary app layout. Overlay placement, animated insets and live orientation/contact synchronization
are unsupported; no dormant options for them are shipped.

Hold an app icon on Home to add or remove a favorite or move it earlier or later. Favorites appear first, with a gold ribbon. The layout is saved in the user's home directory. In Running, the close button asks the app to close. A document with unsaved edits can still ask whether to save.

## Clock and notifications

Pull down from the status bar to open Notifications. Clock and Notifications are also in the launcher. Clock shows local time and runs a countdown against the session’s monotonic clock while another app is in front or the phone is locked. The timer wakes the Lock Screen with Open and Dismiss. Open authenticates before showing Clock. An ordinary notification shows only a count on the Lock Screen. The unlocked history keeps the latest 24 distinct messages and can open the originating app, dismiss a message, or mute banners from a source. The launcher plays a short timer chime when there is a playback service.

Native programs receive a dedicated `notifications` channel alongside their window. Write one short UTF-8 message (at most 160 bytes, no control characters or handles). The launcher supplies the source identity over its private connection to windowd. Completing an Oscar chat reply uses this channel. History and countdowns last for the running session.

## Integration and acceptance

Every machine has the same programs. The launcher's registry and `tools/ship.py`'s table are the one list, built for the machine's architecture; a program adapts to the screen and to the services a machine has inside its own code, as the Browser's layout does by width and as GPS does when there is no receiver. Settings has one panel per shared service it can change, Bluetooth first (`bluetooth/control`): it offers what Describe says works (power and a search on the phones, which cannot pair yet), says Unavailable when there is no controller, and shows the names a search finds in its window only, never in a log. A boot image for a machine with no root to ship to yet (the QEMU phone profile, the OnePlus 6 image) carries `ship.image_apps`: the table's native programs, in the launcher's order. Those that want a disk or a network start without one. Where there is a disk, `tools/ship.py` puts a program under `/oscar/bin/VERSION` on a running machine and the launcher, which offers whatever came with the boot or is there and looks again every 3 s, shows it on Home; the phone image mounts its disk at `/disk` with `/oscar` on it, the same paths as a desktop's root disk. The Linux programs (Terminal, Doom, Quake) and Python are not in those images: they need unixd and a root, or are built only for x86_64 by this tool.

On the OnePlus 6, `phone/shell_image.py` builds an image that boots into this shell: the CPU window server on the firmware framebuffer with `%mobile=1 %scale=3 %cutout=330x126`, the keyboard, the launcher with `%touch=1`, and the USB console for whenever a host is plugged in. The image is for normal use: the hardware watchdog is not armed (`phone/WATCHDOG.md`, "Normal use"), so the phone runs with the cable out until it is reset (hold power about 12 s); `--probe MS` builds the old test image, which a USB session keeps alive. `qcom-touchd` (`dross/user/qcom-touchd`), an init service, drives the touchscreen and writes its complete contact frames to the seat as `TouchFrame`s, starting each run with a cancel so contacts a previous run left down are dropped. `oscar-touch-seat` (`touch-seat/`) writes `phone-buttonsd`'s key records as `SeatKey`s, which the layout names `Key::VolumeUp`, `Key::VolumeDown` and `Key::Power`; the shell takes the power key on a phone with the Lock Screen enabled. A key worker that stops has its keys released. The shared tray shows battery, Wi-Fi and mobile network status in the status bar when their services are available. It reads the battery from `powerd`, which has read-only PMIC grants, and opens its panels below the bar. The shell, touch and typing ran on the phone (`results/phone-shell/oneplus6-boot-2`). The keys and the battery have not.

The [phone runner](../aarch64/PHONE.md) provisions the service for both devices. Deck `build-desktop.py` builds/packages the keyboard for interactive boots and adds the trusted channel and mobile policy; its existing bounded `--check` boot/recovery path is unchanged. Generic `build.sh` and desktop `tools/ship.py` include the keyboard binary. Desktop machine profiles do not enable mobile policy automatically. `oscar/desktop-touch.conf` shows the minimal service wiring.

Tests cover the status bar's parts against both phones' cutouts and corners, Home's target sizes, paging, taps, pulls and the Running tab, the launcher's list and finger-sized rows, the Browser's phone layout ([browser/shell](browser/shell/README.md)), all four key geometries, overlapping Shift, slide/cancel/repeat, symbol coverage, protocol ownership/duplicates/staleness, composition undo, UTF-8 and grapheme deletion, Next, password state/pixels/semantics/clipboard, native terminal bytes and contact cancellation. QEMU `--check` types through the real virtio multitouch driver into real widgets, tests focus revocation while a key is held, hides/reopens the panel, searches from Home, starts/activates Notepad without duplicating it, switches to the Running tab and starts a program from its icon once. It saves native-resolution screenshots, serial logs, binary hashes and source snapshots under `results/`.

Physical Deck acceptance requires its exclusive gpuq controller reservation and
[established recovery path](../stability/HARDWARE.md). Physical OSCR3 touch/keyboard
acceptance remains pending. The optional D700/Deck hardware-cursor candidate has a separate human
visual gate; it is not included in the documented profiles. QEMU does not establish thumb reach, typing accuracy, input-to-photon latency, GPU scanout behavior or post-suspend physical touch. Phone hardware, the measured cutouts and corners, real Wi-Fi and battery sources and live rotation still need acceptance. Screen-reader touch exploration/announcements, controller key navigation, localized labels, additional layouts, candidate UI, prediction, swipe typing, dictation, autofill, haptics and third-party keyboard installation remain subsequent work. No untested feature switches for these are shipped.
