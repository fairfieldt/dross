# Webb3 editorial research in Scrawl

The Research pane is an opt-in editor and research assistant. It uses a real
Webb3 task, not an editor-local model. Open a draft and choose Research. Before
requesting a review, check the configured Webb3 machine/project and add a
research brief if useful (for example, “Check the performance figures against
this repository at HEAD, and fill the bracketed placeholders”). Scrawl sends the
current Markdown snapshot, including unsaved edits, to that service only when
you request research. It does not send neighbouring files or pictures.

The task can inspect the chosen project and consult appropriate sources. Its
instructions restrict it to editorial feedback and research; the task uses the
ordinary Webb3 permission system, not elevated or automatically approved
permissions. Do not choose a task workspace that has unnecessary sensitive
material. You can inspect the source task in Webb3.

The returned notes identify grammar, clarity, facts, and unresolved draft
placeholders. Sources and uncertainty come from the research task, so check them
before publishing. An Apply button, when a note has a safe literal replacement,
changes only the indicated Markdown span. Notes never rewrite the whole draft;
notes about an unverified fact have no automatic factual insertion. If the
text/location changes, apply is disabled rather than guessing. You can dismiss
notes without changing the document and undo an applied suggestion normally.

## Desktop setup (one time)

Use the same Webb3 server and account you use for ordinary tasks. Scrawl uses a
separate device browser-session key, not a machine-enrollment token, an LLM
provider credential, or an update signing key. Obtain a key through your Webb3
administrator, using Webb3's documented device-key procedure
([Webb3 deployment docs](https://github.com/fairfieldt/webb3/blob/main/docs/deploy.md#device-keys)).
Do not paste a key into a draft, task prompt, source repo, or chat.

Create the private per-user configuration file:

- macOS: `~/Library/Application Support/Scrawl/webb3.json` (mode `0600`)
- Windows: `%APPDATA%\Scrawl\webb3.json` (inside your own account profile only)
- Linux: `$XDG_CONFIG_HOME/Scrawl/webb3.json` (`~/.config/Scrawl/webb3.json` by default, mode `0600`)

For example (replace placeholders with your values, and keep the file private):

```json
{
  "endpoint": "https://webb3.tdf.sh",
  "machine": "pinkerton",
  "project": "/absolute/path/to/research-project",
  "device_key": "YOUR_DEVICE_SESSION_KEY",
  "brief": "Research facts against the selected repository"
}
```

The machine can be its Webb3 machine name or ID. The project is an absolute
folder **on that Webb3 machine**, not necessarily on the computer running
Scrawl. Optionally select a supported `harness` (default `stint`), `model` and
`effort`. If not specified, Webb3 chooses the ordinary defaults. Restart Scrawl
after changing the connection. For a separate profile, set `SCRAWL_WEBB3_CONFIG` to another private configuration file. The endpoint must be an HTTPS origin; Scrawl
will not follow redirects carrying a credential. The standard homelab service
requires the same network access you use for Webb3. Replace an expired device
key rather than copying your browser cookie.

Scrawl keeps the key out of documents, note files, and task prompts. Protect the
configuration file like a password. Its device key gives the same account
access as a Webb3 browser session (including its normal expiry); revoke it in
Webb3 if it is lost or no longer in use.

The browser build and Dross-native build can use the same editing core and file
format; the desktop Webb3 connection is not available in these builds yet.
