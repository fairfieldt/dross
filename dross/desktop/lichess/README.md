# Native Lichess client

`oscar-lichess` uses Oscar widgets, windows, native TCP, and certificate-verified
TLS. There is no web view. The reusable `oscar_ui::widgets::TileBoard` provides
square layout, transparent, antialiased artwork, edge coordinates, model-index
rotation, pointer capture, click/drag activation, arrow-key navigation, Enter/Space activation,
and named cell semantics. Chess rules come from the MIT-licensed `cozy-chess`;
there is no engine, evaluation, or move advice.

The pieces use Colin M. L. Burnett’s classic Cburnett design, also familiar
from Lichess. The artwork is licensed separately under CC BY-SA 3.0; see
[asset attribution](assets/cburnett/ATTRIBUTION.md) and the accompanying license.
The checked-in SVG originals and offline rasterization script retain editable
source; the native executable embeds transparent RGBA sprites and needs no SVG
renderer or downloaded assets. The toolkit composites them over every square
color, including selection and legal-move highlights.

## Use

Open Lichess from the launcher. For local practice, select or drag a piece to
its destination; arrow keys and Enter also choose squares. Flip board changes
orientation; rank numbers and file letters stay on the outer edges. Coordinates
use the existing TeX Gyre Termes serif font from the desktop font bundle
(`file/texgyretermes-regular.otf`), with normal fallback if it is absent.
Choose promotion before moving a pawn to its last rank.

To log in, use your normal browser to create a personal access token at
https://lichess.org/account/oauth/token with **Play with the Board API**
(`board:play`). Paste it into the app's masked Access token field and press
Log in. Never send the token in chat. The app clears the field immediately,
keeps the token only in process memory, and never saves or logs it. Log out or
close the app to discard it. This is personal-token login, not browser OAuth
PKCE; no password is accepted. Revoke tokens on Lichess's token page.

Choose 10+0, 10+5, 15+10, or 30+0 and Find casual game. This creates a real
unrated standard game with another person. Cancel search closes the seek
connection. Existing games arrive on login. Moves remain on the old position
until acknowledged by the authoritative game stream. Failed requests and
broken streams require Reconnect; moves are never automatically retried.
Resign requires a second explicit confirmation. Closing during a game does
not resign; reconnect here or continue on Lichess.

No challenges, chat, rated play, variants, draw offers, takebacks, analysis,
or account changes are implemented. Offline practice is two-player local
movement, not a clocked game against a computer. Server clocks and game end
status are authoritative online; displayed running clocks are estimates.

## Build and provision

Run from `dross/` so its `.cargo/config.toml` selects the freestanding compiler,
archiver, and static relocation settings (requires Rust targets and Zig):

```sh
cargo build --manifest-path desktop/Cargo.toml --release \
  --target x86_64-unknown-none -p oscar-lichess \
  --no-default-features --features app --bin oscar-lichess
```

The normal desktop app catalog and packaging recipes include the executable.
To create the client release archive from committed source:

```sh
python3 desktop/lichess/package-release.py --out target/lichess-x86_64.tar.gz
```

No hardware installation is performed by building. The native executable
requires bootstrap `window`, `network`, fonts as `file/NAME`, `ca` (PEM trust
roots), and `epoch` (Unix boot time). Optional `resolver` provides native DNS;
existing `proxy` supplies a SOCKS5 endpoint with remote DNS. `width` and `height`
come from the launcher. TLS always verifies `lichess.org` and fails without
trust roots or a valid clock.

The existing ISRG public root bundle is granted separately to this app in the
x86/Deck/AArch64/RV desktop configurations. Some existing images supply neither
a DNS resolver nor a SOCKS proxy: they cannot reach hostname-based services
until their network configuration supplies one. Merely adding an app to the
catalog does not establish that platform's network/display acceptance. No
resolver channel is duplicated between independent clients. RV's current
resolver grant remains exclusive to webb3; its Lichess connection therefore
needs a provisioned proxy or a fresh resolver capability.

## Verification

```sh
cargo test --manifest-path desktop/Cargo.toml -p oscar-lichess
cargo run --manifest-path desktop/Cargo.toml -p oscar-lichess \
  --example snapshot -- /path/to/output.ppm
cargo run --manifest-path desktop/Cargo.toml -p oscar-lichess --example public_probe
python3 desktop/lichess/test-qemu.py
```

Tests use fragmented in-memory HTTP fixtures and the real headless toolkit.
The public probe only reads `/api/user/lichess`; no credentials or game actions.
Integrated with canonical main `71bf56a5`, including the subsequent artwork and
coordinate changes. The combined x86-64 client and launcher build, eight client
tests, two RGBA tests, serif-font test and four packaging checks passed.
`test-qemu.py` uses the existing isolated image/firmware workflow with no network,
no private disk and no visible display. It verifies board rendering, e2-e4 with
pointer and keyboard input, and normal window close within a bounded guest run.
A startup connection error now leaves local practice usable.

The host client TLS public probe still timed out at TCP connection establishment;
a separate curl read succeeded. Native online connectivity, account login/play,
and ARM/RV execution remain unverified. The release is the native client plus
launcher, catalog, fonts, trust roots and artwork notices; it does not install or
boot an image. Evidence is in the primary checkout's
`results/lichess-integration-1970/`. The gallery CJK suites remain outside this
focused integration check.

API contract: https://lichess.org/api and the official specifications:
https://github.com/lichess-org/api/tree/master/doc/specs/tags/board
The event stream is opened before seeking; searches stay alive only while
connected. HTTP 429 drops outstanding connections and blocks new requests for
at least one minute. NDJSON lines/bodies have size bounds and each poll reads
at most eight lines per connection. Stream stalls time out after 45 seconds.
