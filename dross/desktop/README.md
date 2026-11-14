# Oscar desktop

See [current source and acceptance boundaries](../STATUS.md) and
[full x86 image packaging](tools/FULL-IMAGES.md) before staging a release.

A workspace for Oscar's window server, GUI toolkit, Trash shell and terminal
emulator. `dross/build.sh` builds the base native desktop binaries; full platform
builders add the app/runtime closure. `init.conf` connects
the session, display and USB input. Desktop Cargo output stays in this
directory's `target/`; platform builders also use their own `dross/target/`
output. The baseline renderer uses the CPU. `gpu/` adds a musl Vulkan compositor
adapter, with its current validation and display limits documented separately.

![Oscar desktop](preview.png)

## Run on the host

```sh
cd dross/desktop
cargo run -p oscar-desktop-host
# Terminal emulator connected to a real PTY:
cargo run -p oscar-desktop-host -- --exec /bin/sh
# Deterministic protocol-to-framebuffer exercise, with no display required:
cargo run -p oscar-desktop-host -- --headless target/desktop.ppm help "echo 'Oscar'"
```

Drag the title bar to move a window. Click its close box to close it. Click the
terminal to type. Ctrl-Tab moves between the terminal and the controls; Tab and
Shift-Tab move between controls and on to the terminal, and Enter or Space activates a
button. Meta-Tab previews running applications in the center of the screen. Keep Meta held and press Tab again to cycle;
Shift-Tab goes back, releasing Meta activates the selection, and Escape cancels. The taskbar buttons activate
running applications; dialogs stay with their app. Alt-Tab keeps its immediate window cycling behavior. Page
Up/Down, the Older/Newer buttons, the wheel and the scrollbar move through terminal
history. `%layout=` on `oscar-session` names the keyboard layouts (`us`, `us-intl`, `ar`), separated by
commas, and Super-Shift-Space goes to the next.

Trash supports `help`, `echo`, `clear`, `history`, `pwd`, `cd`, `ls`, `cat`, and
`exit`, single and double quotes, backslash escaping, cursor editing, and 64 commands
of history. Ctrl-C cancels input; Ctrl-L clears the screen; Ctrl-A/E move to the
start/end; Ctrl-U erases the prefix; Ctrl-D exits an empty prompt. The host backend
reads the actual filesystem with the launching user's privileges. The native
backend exposes only the read-only `file/*` capabilities in its bootstrap message,
other than its fonts.
There are no invented filesystem entries. Pipes, redirection, expansion, and
external commands are not part of Trash's initial command language. Use `--exec`
for an existing shell and its normal process semantics.

The desktop taskbar uses the existing theme, has a tray of status icons on the left, and shows the OS wall clock
on the right in local time (or `--:--` when unavailable): `core/src/timezone.rs` holds each zone's current rule, summer time included, the default is America/Los_Angeles, and `%timezone=` on `oscar-session` names another. Mobile profiles keep their existing navigation. Shared windows
that request the full screen and pointer resizing respect the taskbar's work area. Both shell surfaces use the
trusted `Server::set_app_icon` interface for 16×16 artwork, falling back to a placeholder.

`tray/` is the tray: `oscar-tray`, which init runs as a `service` line (user/init/src/service.rs) with the window
server's `tray` channel, a broker view of its own (`%rules/tray`), and where a machine has them a `wifi` view and the
audio `volume` endpoint. `ship.py --restart oscar-tray` replaces it on a running desktop. It draws a Wi-Fi icon from
`wifi/control`, a battery icon from powerd's `power` and a wired-network icon from netd's `NETWORK_LINKS`, each only
while its service answers, so a machine shows what it has. A press opens that icon's panel above the tray: the Wi-Fi
list (join with a password, disconnect, forget, radio on and off), the battery's level, the wired address. The window
server only draws the 16×16 pictures it is sent and reports presses (`TRAY_ICON`, `TRAY_PRESSED` in `native/src/windowd.rs`).
Icon number 30 is the system volume, where the launcher was given the audio service's control endpoint as `volume`: a
slider and a mute box, and no icon once that endpoint closes. 36 is the microphone, drawn only while `microphone/state` says a program is capturing (it carries a count,
never audio; no panel). 34 is the camera, drawn only while `camera/status` says a program streams (asked once a second; no panel). A press on the clock lists the time zones; the one set is shown at once and kept
as `timezone NAME` in `.oscar/settings` in the user's files, where the tray reads it at the next start. `aarch64/test-virtio.py tray` runs it under HVF with `wifi-fake` and a fake battery.

`ui-native/test-qemu.py --desktop-shell` checks held Meta, forward/reverse cycling, release activation and taskbar
focus using real USB input in an isolated QEMU guest. `OSCAR_UI_QEMU_OUT` can name a short output path on hosts
with a small Unix socket path limit.

## Structure

```text
session supervisor
    ├── windowd ← trusted seat input
    │     └── exclusive display memory
    └── Trash / Terminal
          ├── UI toolkit → Canvas → protocol → windowd
          ├── terminal model ← byte stream
          └── Trash interpreter → filesystem capability backend
```

| Component | Responsibility |
| --- | --- |
| `core/src/protocol.rs` | Versioned packets, exact length checking, bounded uploads, what a frame changed and typed input |
| `core/src/canvas.rs` | Clipped XRGB8888 surfaces, text rasterization, blitting |
| `core/src/server.rs` | Window ownership, quotas, staging/presentation of what a client says changed, focus, stacking, related and modal windows, decoration, drag, input capture and composition |
| `text/` | Unicode text: fonts from memory, shaping, bidi, line breaking, truncation, glyph masks and cache |
| `text-native/` | Fonts as memory objects on dross; a check that renders the text corpus there |
| `fonts/` | Noto fonts for the interface, TeX Gyre and IBM Plex Mono for documents, and their licenses; `fetch.sh` downloads the CJK fonts to `fonts/cjk`, as they are too large to track |
| `core/src/theme.rs` | The desktop's colors and bevel, for the window server's frames on either renderer and for `ui/`'s theme |
| `ui/` | The GUI toolkit: retained tree of controls, layout, damage, focus, events, semantics. [TOOLKIT.md](TOOLKIT.md) |
| `ui-native/` | The toolkit on the window server; `test-qemu.py`, `oscar-uicheck`, `oscar-uidemo`, and `oscar-controls`, a window with every control |
| `ui-gallery/` | For tests and those programs: a form in every language, and the window with every control, with goldens of each control |
| `msgc/`, `intl/` | Message catalogs compiled at build time, and the runtime that formats them |
| `chat-window/` | The chat window |
| `http/` | HTTP/1.1 over any byte stream, on either network |
| `tls/` | TLS 1.3 between that and TCP: `rustls` and `ring` |
| `term/` | A terminal with tabs, and the terminal control the next row uses |
| `trash/` | Trash's window: dock, front panel, scrollbar and terminal, with the shell (`trash`) or a byte stream (`oscar-terminal`); a window on a window server in the same process, for the host and tests |
| `notepad/` | A basic text editor; native, in the directory it is given as `files` |
| `six/`, `six-run/` | A code editor with Vim's keys; native, in the directory it is given as `files`, with a Linux helper for `cargo`, `git` and `rust-analyzer`. [README](six/README.md) |
| `scrawl/` | A word processor whose files are Markdown; native, in the directory it is given as `files`. [DESIGN](scrawl/DESIGN.md) |
| `image/` | PNG and JPEG files as pictures for the toolkit, decoded under limits |
| `launcher/` | Cmd+Space or a gamepad's Steam button, type or tap a program's name, Enter |
| `tray/` | The taskbar's status icons and their panels: Wi-Fi, battery, wired network |
| `chat/` | The chat command and window's program, on the chat window and `http/`. See [Oscar chat](#oscar-chat) |
| `oscar/`, `tools/` | What's on the root disk and how it starts for each machine, and `ship.py` to put it there. See [Shipping a program](#shipping-a-program) |
| `webb3/` | A webb3 client: a sidebar of sections, search, tasks and their filters, live transcripts, inbox, new tasks, Webb with its Notes and Scouts, shared files, the board; native program with TLS or plain HTTP and a device key |
| `vendor/` | `pulldown-cmark` without `std`, and `ring` for the native target; `PROVENANCE.md` in each says what changed |
| `core/src/terminal.rs` | Streaming terminal parser, cell grid, scroll regions, bounded history, alternate screen and key encoding |
| `core/src/shell.rs` | Trash parser, line editing, commands and filesystem interface |
| `host/` | Host display/input, real PTYs, filesystem, headless PPM output |
| `native/` | Dross channel/display adapters and opt-in process launcher |

The entire core is `no_std + alloc`, without global state, syscalls, MMIO, or host
dependencies. Its modules express independent policy; adapters provide mechanisms.
The host deliberately serializes and decodes messages on both sides, exercising
the native wire format rather than reaching into compositor internals.

The visual recipe is 60% NeXTSTEP (charcoal titles, gray bevels, compact vertical
dock), 30% CDE (inset front panel, slate surfaces, grouped controls), 10% System 6
(monochrome marks, crisp borders, stippled desktop), plus 10% BeOS (yellow title
tabs). These are toolkit theme constants and rendering primitives, not image
assets. Controls have concrete actions; the UI carries no infrastructure labels.

[Touch shell and keyboard design](TOUCH.md) covers phone and Deck presentation, the shared launcher and the implemented text-input API. The [6T QEMU layout emulator](../aarch64/PHONE.md) runs real apps and the system keyboard at native 6T/Deck resolutions in both orientations.

## Launching

`launcher/` starts each program in its environment: native or Linux. A handle it was given as `grant/PROGRAM/NAME`
reaches only that program, as `NAME`. Memory, such as a key, goes to every start. A directly passed channel serves
one client; use broker services for reusable file/network access.

A `services` handle, a view of the service broker, gives the programs that need files or the network a fresh connection
each time they start, so any number can run. In `init.conf`:

```
channel netadmin
channel fsadmin
channel services
broker @netadmin=admin/net @fsadmin=admin/files @services=view/desktop %rules/desktop=files:files,net/connect:network
native unix-netd ... @netadmin=services
native fsd ... @fsadmin=services %files-root=/home
native oscar-launcher ... @services=services
```

A view reaches only the names in its rules. netd registers `net/connect`, `net/listen`, `net/network` and `net/datagram`;
fsd registers `files` and `files-read`, reaching `files-root`, and with `%programs-root`, `programs`, read-only, reaching that.

For a direct named connection, webb3 takes `network` and `resolver` from netd.
Profiles using a SOCKS proxy resolve names there and need only `network`.
ARM starts its local proxy; x86 requires explicit proxy/direct-peer configuration.
`files` holds attachments, drafts and preferences under `.webb3/SERVER`, and
Settings credentials as plain text in `.webb3/servers.json`. Without it, settings
last only for that process and files cannot be saved. An optional `key` memory
object supplies a device key; `webb3` supplies HOST:PORT. Minimal proxy wiring
(the proxy itself must be running):

```
broker @netadmin=admin/net @services=view/desktop %rules/desktop=net/connect:network
native unix-netd ... @netadmin=services
native oscar-launcher ... @services=services @module/oscar-webb3=module/oscar-webb3 %proxy=127.0.0.1:1055 %webb3=HOST:PORT
```

With a `ca` grant, a memory object of PEM certificates, webb3 uses TLS 1.3 and trusts only those. Pass `%epoch=$boot-epoch`
for checking dates; without it no certificate is accepted. `webb3/ca/roots.pem` has the roots for Let's Encrypt, which
signs `webb3.tdf.sh`. With `%webb3-at=ADDRESS:PORT` it connects there, for a server whose name leads somewhere this
machine can't reach, and the server must still prove it is the name in `webb3`. Without a `ca` grant it uses plain HTTP.
`%proxy=ADDRESS:PORT` makes its connections through a SOCKS5 proxy, such as `tailscaled`'s, which also resolves the names; a
server's name then needs the proxy to know it. `%open=NUMBER` opens a task once the list comes. The log has counts and errors, not what tasks say.

Full profiles start without a private device key. Open webb3 Settings to add a
server (for example, `https://webb3.tdf.sh`) and key; persistent `files` keeps them
across app starts. Real server authentication and tailnet enrollment require separate acceptance. A boot-module
`key` grant is still supported and makes that image private.

## Oscar chat

`chat/` talks to Oscar the Grouch through a trashcan server's Responses API: `oscar-chat` in a terminal, and
`oscar-chat-gui`, the chat window (`chat-window/`), a native program on dross that connects to windowd as a
`client/NAME` that `oscar-session` passes through, with its fonts passed as `file/NAME`. Enter sends; Page Up and Page Down scroll; Clear starts a new
conversation. Arguments to either are an opening message, said first.

The command's server comes from `--server HOST:PORT`, `OSCAR_CHAT_SERVER`, a `server HOST:PORT` line in
`/etc/oscar-chat.conf`, else 127.0.0.1:8000. The window's comes from its `server` value, else 127.0.0.1:8000. It reaches
the server through a `network` capability from netd (`native/connect`), and a `resolver` capability
(`native/resolver`) if the server is named by a hostname.

`http/` is the HTTP/1.1 client over any `Transport`, with TCP from `std::net` or Oscar's network service.

```sh
cargo run -p oscar-chat --bin oscar-chat -- --server HOST:8000
```

A new window opens beside the open ones when it fits on the screen, else cascaded over them.

## Python

`user/python` is MicroPython 1.29 as a native program, `oscar-python`. `user/python/build.py` fetches its pinned source
and builds it. It takes `console` for its prompt and `files` for scripts, `import` and module `oscar`; an argument is a
script to run, whose exit code is the program's:

```
channel term
channel files
native fsd @disk=block @files=files %writable=1 %files-root=/home
native oscar-session ... @module/oscar-terminal=module/oscar-terminal @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf @module/NotoSansMono-Regular.ttf=file/NotoSansMono-Regular.ttf @term=terminal %app=terminal
native oscar-python @term=console @files=files
```

Module `oscar` has `read`, `write`, `remove`, `mkdir`, `listdir`, `ticks_ms` and `sleep_ms`. Paths are relative to `files`.

## Build and verify

```sh
fonts/fetch.sh
cargo test --workspace
text-native/test-qemu.py
ui-native/test-qemu.py
ui-native/test-qemu.py --keyboard  # types through the USB seat on each layout, with the test composer
ui-native/test-qemu.py --chat
ui-native/test-qemu.py --trash  # Trash's commands, controls and history, then exit
ui-native/test-qemu.py --apps   # terminal, Notepad and the launcher; set OSCAR_UNIX_MODULES
ui-native/test-qemu.py --scrawl  # Scrawl: types, formats, uses the menus and saves
ui-native/test-qemu.py --controls  # the window with every control, from the keyboard, reading each way
ui-native/test-qemu.py --chat-network  # the chat window against a fake server; set OSCAR_UNIX_MODULES
ui-native/test-qemu.py --python  # MicroPython's checks, then its prompt in the terminal
ui-native/test-qemu.py --selfhost  # Builds Notepad in the terminal on dross and opens what it built; see linux/selfhost
ui-native/test-qemu.py --six  # Six: opens a file, edits with Vim's keys, saves, and checks the bytes and the execute bit on the disk
ui-native/test-qemu.py --six-linux  # Six's helper: a command in its terminal, Git and a language server; set OSCAR_UNIX_MODULES
ui-native/test-qemu.py --six-source  # What Six is given through the broker, and what it gets without it
ui-native/test-qemu.py --six-real  # Real Git, Cargo and rust-analyzer in Six; needs linux/selfhost/fetch.py
ui-native/test-qemu.py --six-ship  # The same on a root with no Git or rust-analyzer, until tools/ship.py --tools sends them
ui-native/test-qemu.py --six-deck  # The same on a Deck's layout: a root in memory, with the project and tools on a disk at /data
ui-native/test-qemu.py --six-cost  # What a key costs in Six's native build
ui-native/test-qemu.py --services  # Two Pythons, Notepad and two chat windows through the service broker
ui-native/test-qemu.py --disk-desktop  # a desktop with only the core in its boot image, the rest from the root disk
ui-native/test-qemu.py --webb3  # native webb3 against a fake server that answers as a task writes, then search and the window's keys; set OSCAR_UNIX_MODULES
ui-native/test-qemu.py --webb3-tls  # the same over TLS; also needs openssl
ui-native/test-qemu.py --webb3-servers  # a key typed into Settings takes it to a second server, over TLS; also needs openssl
ui-native/test-qemu.py --webb3-disk  # with files and the network through the broker, keeping a draft across a reboot and attaching a file from the disk; also needs debugfs
ui-native/test-qemu.py --webb3-files  # saves a file larger than memory to a disk and shows text and pictures, and each way a save fails; also needs debugfs
ui-native/test-qemu.py --webb3-files-tls  # the same over TLS; also needs openssl
ui-native/test-qemu.py --webb3-untrusted  # a server it must refuse, with nothing sent; also needs openssl
ui-native/test-qemu.py --webb3-net  # its network thread against a server that fails each way it can; set OSCAR_UNIX_MODULES
ui-native/test-qemu.py --webb3-net-tls  # the same over TLS; also needs openssl
ui-native/test-qemu.py --demo
ui-native/test-qemu.py --play   # the demo in a window, to use by hand
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p oscar-desktop-native --features native --bins --target x86_64-unknown-none
cargo clippy -p oscar-desktop-native --features native --bins --target x86_64-unknown-none -- -D warnings
cargo build -p oscar-trash --features app --bins --target x86_64-unknown-none
```

The native builds produce `oscar-windowd` and `oscar-session`, and `trash` and
`oscar-terminal`, in this workspace's target directory. They don't copy them into
an ESP. `trash` and `oscar-terminal` need `file/NotoSans-Regular.ttf` and
`file/NotoSansMono-Regular.ttf`. See [DESIGN.md](DESIGN.md) for the protocol, resource model, bootstrap
contracts, integration boundary and current limits, and [TOOLKIT.md](TOOLKIT.md) for
the GUI toolkit.

Tests cover malformed/truncated wire data, ownership and input injection,
presentation atomicity, hostile present rectangles, quotas and stale IDs, dragging/focus/capture, clipping,
widget activation, streaming UTF-8/ANSI, history limits, alternate screens,
shell quoting/editing, a complete serialized desktop session, and a real PTY
round trip. Host rendering and native cross-compilation have been checked, and the desktop runs on dross: in QEMU and on a
Mac Pro, on the firmware framebuffer with a USB keyboard and mouse (`../README.md`, "Oscar's desktop").
The host suite includes the real PTY round trip. Host and native desktop Clippy
checks pass with warnings denied.

For formatting, run `rustfmt` only on files in this workspace with
`--edition 2024 --config skip_children=true`. `cargo fmt --all` follows local
dependencies into the driver and kernel workspaces and should be avoided here.


## Graphics and native-window application checks

See [gpu/README.md](gpu/README.md) for the Vulkan renderer and Linux-compat windowd
adapter, [doom/README.md](doom/README.md) for DoomGeneric using native shared
surfaces and physical keyboard state, and [quake/README.md](quake/README.md) for vkQuake,
which renders with Vulkan into its window's native Memory. The QEMU Doom test uses an isolated ESP and
captures real guest scanout; it does not change the installed desktop. These
protocol additions are provisional while the native application API is designed.

## Shipping a program

The boot image holds only the kernel and what reaches the disk and the network. The rest of the desktop is on the root disk under
`/oscar`, so a new version of any of it needs no new image:

```sh
tools/ship.py oscar-scrawl             # builds it and copies it over SSH
tools/ship.py oscar-scrawl --rollback  # back to the one before
tools/ship.py --apps                   # the list of programs, from oscar/catalog.toml
tools/ship.py --system indite          # all of the desktop: programs, fonts, configuration
tools/boot-image.py indite OUT         # the boot image, for what's left
tools/ship.py --tools                  # what linux/selfhost/fetch.py's tars hold that the disk lacks, replacing nothing; listed in /oscar/tools-added.txt
```

Set `OSCAR_HOST` to the machine's address, or use `--host`. The first ship remembers the host's key in `~/.ssh/known_hosts.oscar`.

| On the disk | What it's for | When a new one applies |
|---|---|---|
| `/oscar/bin/VERSION/NAME` | Programs, by window protocol version | Closing and reopening it, or rebooting for the launcher, session and window server |
| `/oscar/apps.conf` | What the launcher lists | The launcher's next opening |
| `/oscar/desktop.conf` | Starts the session and the launcher; read by init after the root is up | Reboot |
| `/oscar/bin/tailscaled`, `/oscar/bin/tailscale`, `/etc/tailscale.sh` | The tailnet, in a loop that restarts it. Enrolling is in the script's comment; `/var/lib/tailscale` keeps the node's keys | Reboot |
| `/oscar/fonts`, `/oscar/data`, `/oscar/bin/gpud`, `/usr/lib/libgpud-new.so` | Handed out when the desktop starts | Reboot |
| `/root/.oscar/webb3-key` | webb3's device key, readable by root only | Reboot |

A new program needs an entry in `oscar/catalog.toml` and a recipe in `tools/app_catalog.py`, and no new launcher: every platform's
image and `tools/ship.py` take it from there ([APPS.md](APPS.md)). Its `reach` says what it reaches through the broker: `files`,
`source` (where code is, for an editor), `network`, `linux` (a helper that starts Linux programs), any of them together, or none. A change to the window protocol
changes `VERSION`: run `--system` for the new one, and the window server and programs change together at the reboot.

A root with Rust on it (`../linux/selfhost`) can build a program on the machine, in the terminal, and ship it to itself:

```sh
cargo build --release --offline -p oscar-notepad --features app --target x86_64-unknown-none
cp target/x86_64-unknown-none/release/oscar-notepad /oscar/bin/VERSION/mine
echo 'mine mine native 560x420 files Mine' >> /oscar/apps.conf
```

Then Cmd+Space, `mine`, Enter. What it reaches is what its line says, and `grant/PROGRAM/NAME` goes by the name it has there.

SSH starts before the desktop, so a desktop that won't come up can still be fixed by shipping again. To add a machine, write its
`oscar/boot-NAME.conf` and `oscar/desktop-NAME.conf`. Its `/oscar` must be in place before it boots this image.
