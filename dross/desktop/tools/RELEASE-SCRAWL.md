# Releasing Scrawl

Scrawl on Windows and macOS updates itself (`scrawl-host/src/update.rs`). This is how a release is made, signed,
hosted and tested. It reuses the homelab's existing webb3 downloads service and the existing Developer ID identity:
there is no new account or paid service.

## What a release is

| Path under `https://webb3.tdf.sh/downloads/scrawl/` | What |
| --- | --- |
| `stable.json` | The signed update feed: version, notes, each platform's archive URL, size and SHA-256 |
| `Scrawl-<version>-macos.zip` | `Scrawl.app`, Developer ID signed and, when asked, notarized and stapled |
| `scrawl-<version>-windows-x64.zip` | `scrawl.exe` at the zip's root |

The feed is one JSON envelope: `{"payload": {…}, "signature": "<base64 Ed25519>"}`. The signature covers
`b"scrawl-update-v1\0"` followed by the exact payload bytes. Every build has the production public key compiled in
(`scrawl-host/build.rs`); the private half never enters the repository. A test build compiles in the test key instead,
so a production build can't accept a test feed and vice versa.

## Hosting and publishing

`https://webb3.tdf.sh/downloads/scrawl/` is the existing webb3 static downloads path, served over HTTPS by the
homelab. It is reachable on the tailnet, so Scrawl checks for updates while Tailscale is on — the same rule as the
Webb Mac app (`webb3/docs/mac-updates.md`). The webb3 server code needs no change: its download endpoint accepts any
platform name.

Publishing uses webb3's `deploy/publish-app.sh`, which

1. uploads each archive under a temporary name and renames it into place; a published archive is never overwritten
   with different bytes;
2. fetches every archive back over HTTPS and compares its SHA-256;
3. only then renames the new `stable.json` into place, by a rename.

A client therefore never sees a feed naming a file that isn't there. To publish, from a webb3 checkout with its
`deploy/targets/homelab.env` (or another target file) and the server's SSH access:

```sh
WEBB3_TARGET=deploy/targets/homelab.env \
  ~/dev/webb3/deploy/publish-app.sh scrawl DIR stable.json \
  Scrawl-<version>-macos.zip scrawl-<version>-windows-x64.zip
```

`tools/scrawl-release.py publish --dir DIR` runs that command, defaulting to `~/dev/webb3/deploy/publish-app.sh`.
For a test server, set `WEBB3_URL`, `WEBB3_HOST`, `WEBB3_SUDO` and `WEBB3_DOWNLOADS` as webb3's docs describe, or
publish into another server's downloads folder.

## Keys

| What | Where |
| --- | --- |
| Production update key | `~/.config/dross/scrawl-update-key.pem`, 0600, on the release machine. Public half is in `scrawl-host/build.rs`. |
| Test update key | `~/.config/dross/scrawl-update-test-key.pem`, public half passed to test builds through `SCRAWL_UPDATE_PUBKEY`. |
| macOS Developer ID | login keychain: **Developer ID Application: Tom Fairfield (YBHNEH8S58)** |
| Notarization | `~/.config/webb3/appstore-connect.json` (the same App Store Connect key the iOS/Mac Webb apps use) |

Make a fresh pair with:

```sh
dross/desktop/tools/scrawl-release.py new-key --out ~/.config/dross/scrawl-update-key.pem
```

Back the private key up in the password manager. Losing it means every user must install the next version by hand.
Never commit it, and never make a test build with the production key's public half by accident: `manifest` prints
the public half it signed with; compare it with `PRODUCTION_KEY` in `scrawl-host/build.rs`.

**Version numbers are monotonic.** `SCRAWL_VERSION` is dot-separated numbers (for example `0.2.0`); a build only
offers a feed whose version is strictly higher. Raise it for every published build, even a rebuild of the same source.

## Making a release

1. Build the host on each platform with the release version and, for a test build, the test key:

   ```sh
   cd dross/desktop
   SCRAWL_VERSION=0.2.0 cargo build --release -p oscar-scrawl-host
   ```

   On Windows (in a checkout at the same commit):

   ```bat
   cd C:\Users\lab\src\dross\dross\desktop
   set SCRAWL_VERSION=0.2.0
   cargo build --release -p oscar-scrawl-host
   ```

   A production build uses the public key in `build.rs`; do not set `SCRAWL_UPDATE_PUBKEY`. For an update test,
   also `--features update-test-accept` and the test key, as the section below shows.

2. Package each platform, in the same directory:

   ```sh
   dross/desktop/tools/scrawl-release.py package --platform macos --version 0.2.0 \
     --binary dross/desktop/target/release/scrawl --out ~/scrawl-release/0.2.0 --sign --notarize
   ```

   `--sign` uses the first Developer ID Application identity; `--notarize` submits the zip to Apple, waits, staples
   the ticket and validates it. Without `--sign` the bundle is ad-hoc signed for local testing only. The Windows
   command is the same with `--platform windows` and the `.exe`; it writes the zip with `scrawl.exe` at the root.
   The Windows executable is **not Authenticode signed** (there is no distribution certificate); Windows shows its
   usual first-download SmartScreen warning. That warning is separate from updater verification: Scrawl verifies the
   Ed25519 feed and the archive's SHA-256 before running anything, and later updates are written and launched by
   Scrawl itself.

3. Back on the Mac, write and sign the one feed naming both archives:

   ```sh
   dross/desktop/tools/scrawl-release.py manifest --dir ~/scrawl-release/0.2.0 --version 0.2.0 \
     --notes notes.md --base-url https://webb3.tdf.sh/downloads/scrawl \
     --key ~/.config/dross/scrawl-update-key.pem
   ```

   This verifies its own signature with `openssl pkeyutl -verify` before writing `stable.json`. `--require-both`
   refuses a feed missing either platform.

4. Publish the folder (see Hosting above), and check the live feed:

   ```sh
   curl -fsS https://webb3.tdf.sh/downloads/scrawl/stable.json | head -c 200
   ```

5. An installed older build notices the bigger version at its next start (or within six hours) and asks before
   downloading; it asks again before restarting. `SCRAWL_UPDATE_CHECK=0` turns checking off for that run.

## What survives an update

The current document's **unsaved** text is written to the document's ordinary autosave file and synced before
anything is replaced; if that write fails, Scrawl refuses to restart and leaves the document open. The new version's
normal startup restore prompt then offers the text back. Saved documents, pictures and the user's own word list are
untouched. On macOS the whole `Scrawl.app` is replaced and the old one is kept until the new version has opened; on
Windows the running `scrawl.exe` is renamed aside, the new file copied in, and a helper waits for the old process to
exit before starting the new one. A new version that fails to start is rolled back to the old one by the helper.

Recovery by hand if a restart is interrupted:

- macOS: `~/Applications/Scrawl.app.old.*` (or the folder Scrawl lives in) is the previous bundle; rename it back.
- Windows: `scrawl.exe.old-<pid>` beside `scrawl.exe` is the previous program; rename it back.

## Testing an old-to-new update without publishing publicly

Use a test feed on a machine you control, a test build with the test key, and a local HTTPS server whose CA the test
machine trusts for this run. `SCRAWL_UPDATE_CA` names that CA's PEM file; it is only for test feeds and does not
bypass the signed-feed check. The full path was tested with:

1. Build the **old** version with the test key and the test-consent feature:
   `SCRAWL_VERSION=0.1.0 SCRAWL_UPDATE_PUBKEY=<test key public> cargo build --release -p oscar-scrawl-host --features update-test-accept`
2. Package it, put `Scrawl.app` in a test folder (not `/Applications`), and note the version:
   `.../Scrawl.app/Contents/MacOS/scrawl --version`.
3. Build and package **0.2.0** the same way, run `manifest` with `--base-url https://<test-host>:<port>/downloads/scrawl`,
   and serve the folder over HTTPS.
4. Start 0.1.0 with `SCRAWL_UPDATE_FEED=https://<test-host>:<port>/downloads/scrawl/stable.json`,
   `SCRAWL_UPDATE_CA=<ca.pem>`, and (test feature only) `SCRAWL_UPDATE_TEST_ACCEPT=1`. Confirm the prompt names
   0.2.0, then the download and the restart; `scrawl --version` in the same path must say 0.2.0.
5. With a dirty named document and with an untitled document, type text, start the update, and confirm the new
   version offers to restore the exact text. The test build's auto-consent stands in for a click where the machine
   has no input automation; production builds always wait for the user's buttons.

To prove a bad feed is refused, change one byte of an archive or sign with another key: the old version must stay at
its version and show that the update couldn't be verified.
