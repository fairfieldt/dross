# Native File import acceptance

This executable uses real FSD endpoints to check the file capability boundary:
picker-style pinned files gain sequential cursors, imported IPC streams preserve
their shared cursor, read-only grants cannot gain write access, and picked save
files support exact writes, seek, truncate, and sync.

From the worktree root:

```sh
python3 dross/toolchain/build.py --arch aarch64 --locked \
  dross/desktop/ladybird/gc/file-probe/Cargo.toml
python3 dross/toolchain/test-cross-vm.py --arch aarch64 --filesystem \
  --program dross/toolchain/target/build/aarch64-unknown-dross/release/ladybird-file-import-probe \
  --marker 'ladybird-file-import: pinned upload/save, shared cursor, read-only ceiling and exact bytes passed' \
  --source-manifest-only --out /path/to/primary/results/file-import --seconds 35
```

The cross runner creates a disposable RAM disk and formats a real ext4 filesystem.
The full browser VM separately tests the original SelectedFile decoder and
FileDownloader through native picker replies.
