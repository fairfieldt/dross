# Desktop settings v1

settingsd registers `desktop/settings` (protocol `0x54544553`, `PROTOCOL_SETTINGS`) with the broker. A client gets it
with a rule `desktop/settings:settings`: the launcher's view has one, for apps whose catalog entry has `settings` reach
(Settings) and for the launcher's own standing grants; the tray's view has one too. A program started from a shell gets
it by opening `/dev/settings`, which asks the user (the launcher's `SHELL_REACHES`).

Every message has a 16-byte header and a UTF-8 body of at most 8 KiB. Only the Wallpaper request transfers a handle. All integers are little endian.

| Message | Header |
| --- | --- |
| Request | `STQ1`, operation u32, request ID u64 |
| Reply | `STA1`, status i32, the request's ID u64 |
| Event | `STE1`, 0 u32, 0 u64 |

One reply comes for each request, in order. Events come only on a connection that has asked to watch, between replies;
a client keeps them for later while it waits for a reply.

| Operation | Request body | Reply body when done |
| --- | --- | --- |
| Describe (1) | empty | a line per key: `NAME<TAB>KIND<TAB>VALUE<TAB>DEFAULT` |
| Get (2) | `KEY` | the value |
| Set (3) | `KEY VALUE` | the value now in force |
| Reset (4) | `KEY`, or `all` | the value now in force; empty for `all` |
| Watch (5) | empty | empty |
| Grants (6) | empty | the permission lines, `shell REACH allow`, a line each |
| Grant (7) | a permission line | empty |
| Revoke (8) | a permission line | empty |
| Wallpaper (9) | empty, with one readable file endpoint | empty on success |
| App Access (10) | installed program ID | space-separated disabled inputs |

Kinds: `zone` (an IANA name), `choice W1 W2...`, `layouts L1 L2...` (a comma list of those, each once, at least one),
`range MIN MAX`, `flag` (`0` or `1`), `seconds MIN MAX` (or `never`).

Status: 0 done; -1 denied (a connection that may only read asked to change something); -2 no such key on this machine;
-5 the key's owner refused the change or didn't answer, and nothing was saved; -22 not a value the key may hold, or a
malformed request. Set's and Reset's replies carry the value in force whatever the status, so a control can go back to
it.

An event's body is `KEY VALUE` for a key whose value changed, or `permissions` when the permission lines did. A key a
client hasn't seen means one has appeared on this machine (a battery, found once powerd has read it): Describe again.

Only keys whose owner is on the machine are described, read or set (`keys.rs`). A Set is given to the owner first and
saved only if the owner takes it (`service.rs`).

The owners settingsd holds, each named in init.conf and reachable by settingsd alone:

| Bootstrap name | Owner | Keys |
| --- | --- | --- |
| `window` | the session's `settings` channel: `SETV` and `KEY VALUE`, no reply | `timezone`, `clock`, `layout`, `key-repeat-delay`, `key-repeat-rate`, `pointer-speed`, `natural-scroll` |
| `volume` | the audio service's control endpoint (`audiod::stream`, VOLUME_SET) | `volume`, `mute` |
| `wifi/control` in its broker view | the Wi-Fi service (SetRadio) | `wifi` |
| `display-brightness` | apple-dcpd (`apple_dcp::brightness`: DBQ1, DBS1) | `brightness` |
| `power-display` | powerd (`powerd::display_idle::settings`: PDQ1, PDS1) | `display-off-battery`, `display-off-charger` |

The values are kept in fsd's private `settings` store (`%settings-root`): on hallow on the system disk, elsewhere on the
data disk, hidden from the user's files. Its files are `settings`, a key and value a line, and `permissions`, a
permission line each; lines settingsd doesn't know are kept. The tray's `.oscar/settings` and the launcher's
`.oscar/permissions` in the user's files are imported once; the store then holds the line `imported`.

Settingsd validates the selected JPEG or PNG and keeps a private copy. The session receives the decoded pixels and the chosen fit mode over its private settings channel. Changing the original file leaves the saved background intact.

On phones the compositor uses the private settings channel to query, enroll and verify the six-digit passcode. Settingsd stores a salted Argon2id verifier and failed-attempt count in its private directory. The public settings API provides no credential operation.
