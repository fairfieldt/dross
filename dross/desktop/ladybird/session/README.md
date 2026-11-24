# Native session storage acceptance

The frontend compiles the authenticated upstream `UI/Qt/SessionStore.cpp` and
`SessionHistorySnapshotStorage.cpp` directly. Both files are independent of Qt.
They use the existing native SQLite VFS under the delegated private profile.

Build the acceptance executable after the full native C++ graph:

```
LADYBIRD_GC_BUILD=.../target/gc-arm \
  python3 runtime-js/build.py --prepared --arch aarch64 --package session-probe --out RESULTS
```

Run `ladybird-session-probe` with the SDK VM harness and `--filesystem`. It
checks the original schema migrations, a populated older schema, future-schema
rejection, closing and reopening the database, history blobs, pinned tabs,
window geometry, recently closed tabs, and unclean versus clean exit recovery.
The same executable checks real volume capacity through read-only Directory
grants, rejected paths, and a change in allocated filesystem blocks.

The VM filesystem is disposable. These checks do not substitute for the
browser's UI lifecycle and save-picker acceptance tests.
