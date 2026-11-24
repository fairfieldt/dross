# Native download destinations

The frontend transfers the writable File returned by Oscar's save picker to
`ladybird_download_register`. The function consumes the handle on every path
and returns a positive token or negative errno. Resolve the original chooser
promise with `/.ladybird-download/<token>/<basename>`. This is a registry key,
not a path to open. Cancel an unused selection with `ladybird_download_cancel`.

`prepare.install` adapts the original FileDownloader. Requests, segmentation,
retry, pause, progress and download metadata remain upstream implementations.
Data is staged under the delegated private profile in a `0700` directory. After
the response completes, bounded deferred copies write the exact selected File,
truncate old content, synchronize it and then mark the download complete. The
adapter never opens the selected file's parent. A canceled or failed copy may
leave partial contents in the selected File; the grant does not provide the
directory authority required for atomic replacement or removal.

File capabilities do not survive process exit. To resume a persisted download,
ask the user to select a destination again and call the public
`FileDownloader::set_native_download_destination(id, path)` before `resume_download`.
The original private staging file remains the source for resumed network data.
Tokens use fresh random values, so a saved token cannot accidentally select a
later process's newly granted file.

`runtime-js/build.py --package download-probe` builds the native filesystem VM
check for exact bytes, truncation, synchronization, canceled selections,
cancellation between short reads and private staging. Run it with `--filesystem`
using the SDK's VM harness. This probe checks the File capability adapter;
browser UI acceptance separately checks the save picker and original downloader.
Set `LADYBIRD_GC_BUILD` to the Core build being tested (`target/gc`, `target/gc-arm`,
or `target/gc-rv` after the complete build).
