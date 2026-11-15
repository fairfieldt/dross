# System Preferences for Oscar

A design for one place to change Oscar's settings and those of the system under it. Approved by #2019 on
2026-11-14 with the review decisions of section 14, which are applied throughout. Written against `webb3/8feddf3cda` at
7e7c7af7d. Paths are relative to the repository's `dross/` workspace.

## 1. Summary

- **Grow the existing app; don't add a second one.** `desktop/settings` (`oscar-settings`, "Settings" in the catalog,
  one Bluetooth panel) becomes System Preferences: a list of pages beside the page, which collapse to one column on a
  phone. One program, one code base, every platform (`AGENTS.md`, `desktop/APPS.md`).
- **Add one small service, `oscar-settingsd`,** as the single keeper of the plain values the desktop remembers. It
  keeps them in an fsd private store named `settings`, imports the tray's `.oscar/settings` once, and validates, saves,
  applies and re-applies them. Services that
  already own rich state (Wi-Fi networks, Bluetooth bonds) keep owning it, and the app talks to them directly as it
  does now.
- **Show only what works on this machine.** A page appears when its service is there; a control appears when the
  service says it can do it; a choice with one option is not shown. No dormant switches.
- **Most of what a preferences app usually offers does not exist yet under Oscar.** Section 3 is the inventory. The
  design sorts every candidate into: works today, needs a setter (and which one), or not proposed (and why).
- **Power users get the same settings three more ways:** an All Settings page (every key, its value and default), a
  `settings` command in a shell, and the text file itself.

The decisions taken in review are in section 14; section 12 records them.

## 2. Principles

Taken from how Oscar's apps and services already work, not invented for this app.

1. **The program asks the service; the window is the window alone.** `lib.rs` is a pure window with a `Request`
   enum, `build`, `show_*` and `handle`; `bin/` holds the bootstrap and the service clients; `tests/window.rs` drives
   it headless. This is the split `settings`, `notepad`, `gps` and `recorder` use today.
2. **Describe decides.** A page offers what its service's Describe says works now, as the Bluetooth panel does
   (`operation::POWER`, `DISCOVER`, `PAIR`, `CONNECT`).
3. **Changes apply at once.** No Apply, OK or Save buttons. A control shows the real value: if a change is refused it
   goes back, with one line saying so.
4. **One writer per stored thing.** The Wi-Fi service owns saved networks, the Bluetooth service owns bonds,
   settingsd owns its private `settings` store, which holds the settings and the permissions.
5. **An option needs a reason** (`AGENTS.md`: "Only add or retain an option when evidence shows a clear benefit").
   Standard, clearly useful settings (brightness, when the display turns off, key repeat) qualify. Tuning knobs
   (the CPU governor's constants, Wi-Fi power save) do not, and stay out of the UI and out of the key list.
6. **Copy is short, plain and instructional.** Labels name the thing. No status badges, no infrastructure names, no
   explanations of how it works. Names that a search finds (Bluetooth devices, Wi-Fi networks) are shown in the window
   only and never logged, as today.
7. **Everything restarts.** settingsd and the app can be stopped, shipped (`desktop/tools/ship.py`) and started on a
   running system. Clients reconnect; settingsd re-applies saved values when it or a service it applies to comes back.

## 3. What exists today

### 3.1 What a user can change now

| Thing | Where it is changed | Service | Kept across restart |
| --- | --- | --- | --- |
| Bluetooth on/off, search, pair, connect, forget | Settings app | `bluetooth/control` | Bonds yes (fsd private `bluetooth` store); on/off no |
| Wi-Fi on/off, join, disconnect, forget | Tray panel | `wifi/control` | Networks yes (fsd private `wifi` store, 16 at most); on/off no |
| Volume, mute | Tray panel | audio `control` endpoint (`VOLUME_GET`/`VOLUME_SET`, 0..=100) | No (returns to 50) |
| Time zone | Tray clock panel | window server (`ZONE` on the tray's channel) | Yes, `timezone NAME` in `.oscar/settings`, re-sent by the tray at start |
| Keyboard layout | Super-Shift-Space cycles the boot list | window server | No; `%layout` is set by no platform, so it is always U.S. |
| Shell programs' use of microphone or Bluetooth | Launcher prompt: Deny, Allow once, Allow always | launcher | Yes, `shell REACH allow` in `.oscar/permissions`; nothing lists or removes a grant |
| Camera auto exposure, low light, mains frequency | Camera app | `camera` (`SET_CONTROLS`) | No |

### 3.2 Fixed at boot or in code

| Thing | How it is fixed today |
| --- | --- |
| Display turns off after | `OFF_ON_BATTERY_NS` 120 s, `OFF_ON_CHARGER_NS` 600 s, `DIM_BEFORE_OFF_NS` 30 s (`user/powerd/src/display_idle.rs`); hallow only |
| Brightness | `%brightness=0..510` on apple-dcpd at boot; no run-time channel. No backlight code for Deck or phones |
| Scale, rotation | Session boot values `%scale` (1 to 4), `%rotation` |
| Language | `%locale` boot value, set by no platform. Every app ships `en` only; `Intl` is fixed for the life of a process |
| Clock format | Always 24-hour `HH:MM` (`core/src/server_desktop.rs`, `server_home.rs`) |
| Key repeat | 500 ms, then every 33 ms (`desktop/core/src/seat.rs`), repeated in each seat provider |
| Pointer speed, scroll direction | Raw mouse motion; trackpad motion divided by 8, scroll direction fixed (`user/apple-mtp`) |
| Theme, desktop background | One theme (`core/src/theme.rs`, `ui/src/theme.rs`); no wallpaper |
| Shell shortcuts | Fixed in `core/src/server.rs` |
| Network addresses, DNS | netd boot values; run-time changes apply to TUN links only |
| Machine name | unixd `%hostname`, default `dross`; tailscale's name is set once at enrolment |
| Clock | Read from hardware at boot; `clock_settime` is refused. No NTP |
| Services | init's `initctl` (List, Stop, Restart, Start), root only |
| Users, passwords, screen lock | None: one user, no password logins |

### 3.3 What the toolkit offers

Everything the pages need is in `oscar-ui` already: `List` (navigation, rows with detail and trailing text),
`Stack`, `Split`, `Scroll`, `Grid`, `Row`, `Column`, `Label`, `Button`, `Checkbox` (with a detail line),
`RadioGroup`, `Select`, `Slider`, `NumberField`, `TextArea::field`/`secret`, `Alert`, `Dialog`. There is no switch
control; on/off is a `Checkbox`, as the tray's Wi-Fi panel does. **The design adds no controls and no theme changes.**

webb3's own Settings section (`desktop/webb3/src/window/settings.rs`) is the model for many pages in one window: a
navigation `List`, a `Stack` of pages with one file per page, and list and page taking turns below a width
(`STACK_BELOW`).

## 4. The window

### 4.1 Wide (desktop, Deck)

Catalog size 720x480, resizable down to 320x400.

```text
+-- Settings ---------------------------------------------------------+
| [Search          ] | Display                                        |
|                    |                                                |
|  Wi-Fi             |  Brightness        [=========|------]          |
|  Bluetooth         |                                                |
|  Sound             |  Turn display off                              |
| >Display           |  On battery        [2 minutes      v]          |
|  Keyboard          |  On charger        [10 minutes     v]          |
|  Pointer           |                                                |
|  Date & Time       |                                                |
|  Permissions       |                                                |
|  About             |                                                |
|  Advanced          |                                                |
|  All Settings      |                                                |
|  Services          |                                                |
+---------------------------------------------------------------------+
```

- Left: a search field over a navigation `List` (`List::new().navigation().without_type_ahead()`), 180 wide.
  "Advanced" is a `ListRow::heading`.
- Right: a `Stack` with one page showing, inside a `Scroll`, its content held to a line length
  (`Column::most_width`). The page's name is its first line.
- A page is a `Grid` of label and control, so labels and controls line up and mirror in right-to-left languages.
  A group of related rows has a one-line heading (`Label`) and a rule above it.

### 4.2 Narrow (phones, a small window)

Below 520 wide the list and the page take turns, as webb3 does.

```text
+----------------------+      +----------------------+
| [Search            ] |      | [Back]  Display      |
|  Wi-Fi               |      |                      |
|  Bluetooth           | ---> |  Brightness          |
|  Sound               |      |  [=======|-------]   |
|  Display             |      |  Turn display off    |
|  Keyboard            |      |  On battery          |
|  ...                 |      |  [2 minutes       v] |
+----------------------+      +----------------------+
```

- The window opens on the list. Choosing a row shows the page with a Back button; Escape also goes back.
- The `Grid` becomes one column: label above control.
- Rows and buttons are at least 44 high (`ROW`, already in `settings/src/lib.rs`; `List::row_least(44)`), on every
  platform: "A mouse loses nothing."

### 4.3 Search

Typing in the field replaces the page list with matches: page names and setting labels, compared as the user's
language folds case (`Intl`). A setting's row shows its page as the detail line. Choosing one opens the page and puts
focus on the control. The index is the app's own message catalog, so it is translated with it. "preferences" and "system
preferences" match the app itself, showing every page. Empty result: `No results`.

### 4.4 Keyboard and tests

- Tab moves list, then page controls. Arrow keys move in the list. Ctrl-F focuses search.
- Every control has a label, so tests find them without pixels: `ui.find(Role::Slider, "Brightness")`.

### 4.5 Which pages show

| The app was given | The service says | The page |
| --- | --- | --- |
| No handle for the service | | Not in the list |
| A handle | Not ready, or stops answering | Shows one line, e.g. `Bluetooth isn't responding.` |
| A handle | Ready | Shows what Describe says works |

This replaces today's `Unavailable` on a machine with no Bluetooth: with more than one page, a page for hardware the
machine lacks is left out. Pages with no service behind them (Keyboard, Date & Time, About) always show.

## 5. Pages

"State" says what each control needs: **works** (the service does it today), **setter** (a constant today; section 7
says what to build), or **store** (works, but is only remembered once settingsd keeps it).

### Wi-Fi

The tray's `WifiPanel`, moved to `desktop/panels` and used by both: a pure window over a `Wifi` trait. One
implementation, two places.

| Control | Kind | State |
| --- | --- | --- |
| Wi-Fi | Checkbox | works (`SetRadio`); store, so off stays off after a restart |
| Networks | List; Join, Disconnect, Forget; password field | works |

Copy: the tray's existing messages (`Connected to {name}.`, `Needs a password`, `Couldn't join {name}. Check the
password.`).

### Bluetooth

Today's panel, unchanged, moved into its own page file.

### Sound

| Control | Kind | Values | State |
| --- | --- | --- | --- |
| Volume | Slider | 0 to 100, step 5 | works; store |
| Mute | Checkbox | | works; store |

The `VolumePanel` from `desktop/panels`. Output and input choice, microphone level and per-app volume have no service behind
them and are not shown.

### Display

| Control | Kind | Values | Default | State |
| --- | --- | --- | --- | --- |
| Brightness | Slider | 1 to 100 | what the panel last reported | setter (apple-dcpd) |
| Turn display off: On battery | Select | 1, 2, 5, 10, 15, 30 minutes, Never | 2 minutes | setter (powerd) |
| Turn display off: On charger | Select | same | 10 minutes | setter (powerd) |

- Brightness never reaches 0: the slider can't turn the screen off.
- A machine with no battery shows one `Turn display off after` row.
- Dimming 30 s before stays as it is; it is not a setting.
- Scale, rotation and resolution are fixed at boot and are not shown (section 8).

### Keyboard

| Control | Kind | Values | Default | State |
| --- | --- | --- | --- | --- |
| Layouts | One Checkbox each | U.S., U.S. International, Arabic (`core/src/layouts.rs`) | U.S. | setter (window server; the cycle exists, a way to set the list does not) |
| Delay before repeat | Slider | 200 to 1000 ms | 500 | setter |
| Repeat speed | Slider | 2 to 40 a second | 30 | setter |

- At least one layout stays checked. With two or more, one line says how to switch, using the toolkit's own shortcut
  text for the locale: `Press {shortcut} to switch.`
- The test layout (`test-composer`) is never listed.
- The on-screen keyboard has no settings.

### Pointer

| Control | Kind | Values | Default | State |
| --- | --- | --- | --- | --- |
| Pointer speed | Slider | 1 to 10 | 5 (today's motion) | setter |
| Natural scrolling | Checkbox, detail `Content follows your fingers.` | | off for a mouse wheel; today's direction for the trackpad | setter |

Applied in the window server's input entry, so it covers every seat (USB, trackpad, Bluetooth) in one place.
Tap to click is a trackpad feature that doesn't exist yet, not a setting.

### Language

Designed, but hidden until a second language ships (every app has `en` only today; a choice with one option is not
shown).

| Control | Kind | State |
| --- | --- | --- |
| Language | Select, in each language's own name | setter (settingsd gives the launcher `locale`) |

A change reaches apps as they are opened, since `Intl` is fixed for a process's life. One line under the control:
`Apps use it the next time they open.`

### Date & Time

| Control | Kind | Values | Default | State |
| --- | --- | --- | --- | --- |
| Time zone | List with type-ahead and Set (`ZonePanel`, in `desktop/panels`) | 599 zones | `%timezone`, else `America/Los_Angeles` | works |
| 24-hour clock | Checkbox | | on | setter (window server) |

The clock itself comes from the hardware and can't be set, so no date or time fields are shown.

### Permissions

What the user has allowed and can take back.

| Control | Kind | State |
| --- | --- | --- |
| `Programs started from a shell can use:` Microphone, Bluetooth | A row each, with Remove | works once settingsd keeps `.oscar/permissions` |

Empty: `Nothing allowed.` Apps' own reach comes from the catalog and can't be changed by the user, so it isn't
listed.

### About

| Line | From |
| --- | --- |
| Version | The image's commit and build date (`%image-time` exists; the commit needs passing on every platform) |
| Model | The machine's model, where the platform reports it |
| Chip | The processor's name, where reported |
| Processors | The count, as P and E cores where the chip has both |
| Memory | The installed memory |
| Data disk, System disk | Each disk's size, where reported |
| Copy | Button: puts the lines on the clipboard |

Each line shows only where the platform reports it. Kept to what helps report a problem.

### Advanced: All Settings

Every key settingsd describes on this machine.

```text
| [Search                ]                               |
|  brightness                                       60   |
|  display-off-battery                             120   |
| *key-repeat-delay                                350   |
|  timezone                        America/Los_Angeles   |
|--------------------------------------------------------|
|  key-repeat-delay         [ 350 ]   Default 500  [Reset]|
```

- A `List`: key, value as trailing text, a mark on those changed from the default.
- Selecting a row shows its editor under the list: the control for its type (NumberField with the key's range,
  Checkbox, Select, text field), its default, and Reset.
- `Reset All…` asks first: Alert `Reset all settings?`, detail `Every setting returns to its default.`, buttons
  Cancel and Reset (destructive, so Enter cancels).
- Same keys, same validation and same effect as the pages. It can't set anything the pages' owners would refuse.

### Advanced: Services

| Control | Kind | State |
| --- | --- | --- |
| Services | List: name, with `Running` or `Stopped` trailing | setter (a narrowed view of init's List) |
| Restart, Stop / Start | Buttons for the selected row | setter |

- Restart and Stop ask first: Alert `Restart {name}?`, buttons Cancel and Restart.
- Only services init marks safe to restart from here get buttons. A storage driver under a writable mount, the
  window server and init's own dependencies never do: restarting those can lose data or end the session.
- This page is the last to build and needs its own review (section 9, phase 4).

## 6. Authority

The app gets a service only if its catalog entry says so, through the launcher's broker view, as `bluetooth` works
today. New reach words, each given to Settings alone:

| Reach | Service | Gives | Phase |
| --- | --- | --- | --- |
| `bluetooth` | `bluetooth/control` | existing | - |
| `wifi` | `wifi/control` | scan, join, saved networks, radio | 1 |
| `settings` | `desktop/settings` | read and change keys, and the permission lines | 2 |
| `services` | a narrowed init control | list; restart, stop, start of marked services | 4 |

- Settings never gets the display, the SMC, the audio device, `initctl`, a System resource or another app's files.
  It asks settingsd, and settingsd asks the owner.
- settingsd admits a connection as **read** or **change**. The tray and Settings get change. Read exists so the
  launcher can learn `locale`.
- `settings` joins `SHELL_REACHES`, so the `settings` command started from a shell raises the existing Deny /
  Allow once / Allow always prompt.
- Catalog entry becomes `size = "720x480"`, `reach = ["bluetooth", "wifi", "settings", "services"]`, with `uses`
  lines saying what it does without each (the page is left out).

## 7. settingsd

A native service (`desktop/settingsd`, program `oscar-settingsd`), run by init as a `service`, listed in the catalog
with `listed = false` as the tray is.

### 7.1 Why a service

Two programs already need to change the time zone (the tray's clock panel and this app), and a file can have one
writer. The tray is also absent on two platforms (`five`, `phone`), so it can't be the keeper. The rest follows from
having one keeper: validation in one place, values re-applied after any restart, and the same keys for the pages, All
Settings and the command.

### 7.2 Store

- An fsd private store named `settings`, as Wi-Fi's networks and Bluetooth's bonds are kept. On hallow it is on the
  system disk (dross-data, `/system/settings`) beside them, so preferences survive without the data disk; on platforms
  with one disk it is a private store on that disk. The format is the old file's: a setting to a line, `timezone
  America/Los_Angeles`. Lines it doesn't know are kept.
- The permissions are kept in the same store, format unchanged (`shell microphone allow`). The launcher reads and adds
  through settingsd; Settings removes through it.
- An existing `.oscar/settings` and `.oscar/permissions` in the user's files are imported once, when the store has no
  settings yet. From then on the tray and launcher neither read nor write those files. A hidden store loses power users
  nothing: All Settings and the `settings` command show every key.
- Without a store, changes apply and last until restart.
- Value order: saved setting, else the boot value of the same name, else the built-in default. Keys reuse boot value
  names where one exists (`timezone`, `layout`, `locale`, `brightness`). This also fixes a gap: the zone panel shows
  the saved zone or the built-in default today, never the boot `%timezone`.

### 7.3 Keys

| Key | Type and range | Applied to | Page |
| --- | --- | --- | --- |
| `timezone` | IANA name | window server | Date & Time |
| `clock` | `24` or `12` | window server | Date & Time |
| `layout` | comma list of layout names, in order | window server | Keyboard |
| `key-repeat-delay` | 200..=1000 ms | window server or seats (7.5) | Keyboard |
| `key-repeat-rate` | 2..=40 a second | same | Keyboard |
| `pointer-speed` | 1..=10 | window server | Pointer |
| `natural-scroll` | `0` or `1` | window server | Pointer |
| `locale` | comma list of BCP-47 tags | launcher, for apps it starts | Language |
| `volume` | 0..=100 | audio control | Sound |
| `mute` | `0` or `1` | audio control | Sound |
| `wifi` | `0` or `1` | `wifi/control` SetRadio at start | Wi-Fi |
| `brightness` | 1..=100 | apple-dcpd | Display |
| `display-off-battery` | seconds, 60..=1800, or `never` | powerd | Display |
| `display-off-charger` | same | powerd | Display |

A key is described only on a machine where its owner is present, so All Settings and the command never list a
setting that does nothing.

### 7.4 Protocol (`desktop/settings`)

In the style of the control protocols it sits beside (`user/wifi-control/PROTOCOL.md`): bounded messages, no
operation blocks.

| Operation | Does |
| --- | --- |
| Describe | The keys on this machine: name, type, range or options, default, whether changed |
| Get | One key's value |
| Set | Validate, apply to the owner, then save. Refused if the owner refuses; nothing is saved then |
| Reset | Back to the boot value or default; `all` for every key |
| Watch | Says when a key changes, so the tray's slider and the page stay in step |
| Grants, Grant, Revoke | The lines of `.oscar/permissions` |

### 7.5 Applying

- **Window server:** a private `settings` channel on the session, like `activity` and `status`. It replaces the
  tray's `ZONE` message and carries zone, clock format, layouts, key repeat, pointer speed and scroll direction.
- **Key repeat:** generated in each seat provider today (usbd, apple-mtp, apple-bluetoothd). The timer moves to the
  window server, one for every seat, and the seats stop generating repeats.
- **Audio:** settingsd holds the `control` endpoint the tray holds today; the tray's slider sets `volume` through
  settingsd.
- **powerd, apple-dcpd:** each gains a small control operation (set the two idle times; set brightness), reachable by
  settingsd alone.
- **Launcher:** reads `locale` when it starts an app, in place of its own `%locale`.

### 7.6 Restart

- settingsd restarts: it reads the file and applies every key again. Clients reconnect; until they do, controls are
  disabled, not wrong.
- An owner restarts (driver restart, a shipped build): settingsd reconnects and applies that owner's keys again.
  Each owner's quiesce and grant hand-over is unchanged (`DRIVER-RESTART.md`).
- Set is apply-then-save, so a refused or failed change never becomes the saved value.

## 8. Not proposed

Left out on purpose. Each needs something built underneath, or evidence of a need, before it earns a control.

| Setting | Why not |
| --- | --- |
| Theme, dark mode, accent colour, desktop background | One theme by design ("One theme for now", `TOOLKIT.md`); no `set_theme`, no wallpaper |
| Scale, rotation, resolution, external displays | Boot values; the window server can't change them while running, and `dcpext` is excluded. A "restart to apply" switch is not offered |
| Shortcuts | Fixed in the server; no demonstrated need to rebind |
| CPU governor, Wi-Fi power save | Performance tuning: needs a repeatable end-to-end improvement first (`AGENTS.md`) |
| Static address, DNS | netd changes only TUN links at run time |
| Machine name | Three unconnected names (unixd, tailscale, Bluetooth); needs a design of its own |
| Set date and time, NTP | The clock comes from hardware and can't be set |
| Output or input device, microphone level, per-app volume | No service support |
| Charge limit, sleep, lid and power button behaviour | No charge control; Apple sleep is unsupported; lid and button are fixed |
| Camera exposure, low light, mains | Already in the Camera app, where the picture is |
| Location on/off | The GPS app starts and stops the receiver |
| Battery and wired network status | Already in the tray; a page with nothing to change is not added |
| Apps' reach, default apps, startup apps | Fixed by the catalog |
| Users, passwords, screen lock | No accounts exist |
| Storage use | The native file service has no free-space operation |
| Restart, Shut Down | Already in the launcher |

## 9. Phases

Each phase is shippable to a running Dross with `tools/ship.py` and useful by itself. Phases 1 and 2 ship together, so no release has
two writers of the time zone.

| Phase | What | Needs underneath |
| --- | --- | --- |
| 1. The window | List and pages, narrow layout, search. Bluetooth (moved), Wi-Fi (the shared panel), About. The tray's panels move to `desktop/panels` | Reach `wifi`; a launcher view rule `wifi/control:wifi` beside the tray's; the image's commit as a launcher value |
| 2. settingsd | Date & Time, Keyboard layouts, Sound, Permissions, All Settings, the `settings` command. The tray's zone and volume panels go through settingsd; Wi-Fi on/off and volume are remembered | settingsd; the `settings` session channel; reach `settings`; the launcher's permission file through settingsd |
| 3. New setters | Display (brightness, turn-off times), Pointer, key repeat, 24-hour clock | Control operations on apple-dcpd and powerd; pointer scaling and clock format in the window server; the key repeat decision (7.5) |
| 4. Services | The Services page | init marks what may be restarted from here; a narrowed control service; its own review |
| Later | Language | A second translated catalog; the launcher reading `locale` from settingsd |

## 10. Code layout

```text
desktop/settings/
  src/lib.rs                the window: list, stack, narrow layout, search; Request
  src/pages/wifi.rs         wraps oscar_tray::panel::WifiPanel
  src/pages/bluetooth.rs    today's panel
  src/pages/sound.rs  display.rs  keyboard.rs  pointer.rs  language.rs
  src/pages/date_time.rs  permissions.rs  about.rs  all_settings.rs  services.rs
  src/bin/oscar-settings.rs the program: bootstrap, service clients, wait loop
  src/bin/settings.rs       the shell command (phase 2)
  locale/en.mf2
  tests/window.rs           headless, a section per page
desktop/settingsd/          the service, its protocol and client (phase 2)
desktop/panels/             the Wi-Fi, time zone and volume panels, used by the tray and Settings
```

- Each page is a struct with `build`, `show(...)` and `handle(...) -> Option<Request>`, as `Bluetooth` is today, so a
  page is tested without its service.
- The tray's panels move to a crate both use (`desktop/panels`), in phase 1. Settings never depends on the tray.
- One wait loop, as today: `ui.wait` with the short poll (`ASK_MS` 500) only while something the user started is
  under way on the page showing, otherwise the slow look (`LOOK_MS` 3000) or settingsd's Watch.

## 11. Copy

All of it, for review against the copy rules. Existing messages are reused unchanged and not repeated here.

```text
title = {{Settings}}
search = {{Search}}
no_results = {{No results}}
back = {{Back}}
advanced = {{Advanced}}

page_wifi = {{Wi-Fi}}
page_bluetooth = {{Bluetooth}}
page_sound = {{Sound}}
page_display = {{Display}}
page_keyboard = {{Keyboard}}
page_pointer = {{Pointer}}
page_language = {{Language}}
page_date_time = {{Date & Time}}
page_permissions = {{Permissions}}
page_about = {{About}}
page_all = {{All Settings}}
page_services = {{Services}}

not_responding = {{{$name} isn't responding.}}
not_changed = {{Couldn't change {$name}.}}

brightness = {{Brightness}}
display_off = {{Turn display off}}
display_off_after = {{Turn display off after}}
on_battery = {{On battery}}
on_charger = {{On charger}}
minutes = {{{$n :number} minutes}}     (with the plural forms)
never = {{Never}}

layouts = {{Layouts}}
switch_layout = {{Press {$shortcut} to switch.}}
repeat_delay = {{Delay before repeat}}
repeat_speed = {{Repeat speed}}

pointer_speed = {{Pointer speed}}
natural_scrolling = {{Natural scrolling}}
natural_scrolling_detail = {{Content follows your fingers.}}

language = {{Language}}
language_next_open = {{Apps use it the next time they open.}}

time_zone = {{Time zone}}
clock_24 = {{24-hour clock}}

shell_can_use = {{Programs started from a shell can use:}}
remove = {{Remove}}
nothing_allowed = {{Nothing allowed.}}

version = {{Version}}
copy = {{Copy}}

default_value = {{Default {$value}}}
reset = {{Reset}}
reset_all = {{Reset All…}}
reset_all_title = {{Reset all settings?}}
reset_all_detail = {{Every setting returns to its default.}}

running = {{Running}}
stopped = {{Stopped}}
restart = {{Restart}}
stop = {{Stop}}
start = {{Start}}
restart_title = {{Restart {$name}?}}
stop_title = {{Stop {$name}?}}
```

The shell command, for power users:

```text
settings                 every key and its value
settings KEY             one value
settings KEY VALUE       change it
settings reset KEY|all
```

## 12. Decisions

Taken in review (section 14):

1. **Name:** "Settings".
2. **Store:** an fsd private store named `settings` (7.2), with a one-time import of `.oscar/settings`.
3. **Services page:** built, guarded (section 5).
4. **About:** version, model, chip, processors, memory and disk sizes, where reported.
5. **Phase 3:** all six setters; key repeat moves to the window server.

## 13. Testing

- `settings/tests/window.rs`: each page headless against stand-in service answers, in the style of the existing
  Bluetooth tests: what shows for each Describe, that a refused change goes back, the narrow layout, search, and
  that no page for a missing service is listed.
- settingsd: parse and keep unknown lines; value order (saved, boot, default); refuse out-of-range; apply-then-save;
  re-apply after its own restart and after an owner's.
- On a running Dross: ship the app and settingsd, change each setting, restart settingsd and the owner
  (`DRIVER-RESTART.md`), and check the value holds. Hallow for Wi-Fi, Bluetooth, Sound and Display; the phone shell
  for the narrow layout and touch rows; QEMU with `bluetooth-fake` for the rest.
- `tools/test_app_catalog.py` covers the new reach words and the unlisted `oscar-settingsd`.

## 14. Review decisions (#2019, 2026-11-14)

These settle section 12 and amend the design where they differ. Build to this section.

1. **Name: "Settings".** Kept as is. Search matches "preferences" and "system preferences".
2. **Store: the platform's private settings store, not `.oscar/settings`.** settingsd keeps its keys in an fsd private
   store named `settings`. On hallow that is on the system disk (dross-data, `/system/settings`), next to Wi-Fi's networks
   and Bluetooth's bonds, so preferences survive without the data disk. On platforms with one disk it is a private store
   on that disk. `.oscar/permissions` moves to the same store. settingsd imports an existing `.oscar/settings` once, then
   the tray and launcher stop reading or writing those files. Power users still see every key through All Settings and
   the `settings` command, so a hidden file loses nothing.
3. **Services page: build it, guarded,** as section 5 says. Init marks what may be restarted from here. Never offered:
   storage drivers under a writable mount, the window server, init's own dependencies.
4. **About: version, model, chip, processors (P and E counts), memory, and the data and system disks' sizes,** each
   only where the platform reports it. Copy button kept.
5. **Phase 3: all six setters confirmed.** Key repeat moves to the window server (one timer for every seat); the seats
   stop generating repeats.
6. **The tray's panels move into a shared crate (`desktop/panels`) in phase 1.** The tray and Settings both depend on it.
   Settings never depends on the tray.
7. **Phases 1 and 2 ship together,** so no release has two writers of the time zone.
