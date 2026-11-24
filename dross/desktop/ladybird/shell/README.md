# Oscar frontend bridge

This static library connects a native C++ frontend to the existing Oscar browser
controls and shared window. It does not contain Ladybird's rendering engine.
`include/oscar_ladybird.h` defines the C ABI and ownership rules.

The caller supplies a delegated window channel and verified font bytes, then
publishes actual engine tab snapshots. Polling returns navigation requests,
page input and viewport generations. Submit top-down RGBA for the current
generation; frames from an older tab, document or size are rejected. Call
`invalidate_page` when replacing a document. A `PRESENTED` event acknowledges a
compositor snapshot for that generation, not a unique engine frame: chrome
redraws share the generation and pending engine frames may coalesce.

The UI thread must keep polling while the engine works. Shared pixels remain
owned by windowd until its matching `FrameDone`; an unacknowledged submission
fails after three seconds. Queue overflow is an error; callers must stop the
bridge on platform/overflow errors. `frame` copies its input, so C++ can release
the input buffer as soon as the call returns.

The bridge forwards keyboard, text, composition, pointer, wheel and touch events.
Clipboard access and page caret/cursor updates use the delegated window. Script
dialogs, color and selection controls use native modal windows. Open and save
dialogs use the delegated picker and return owned File capabilities. Accessibility
and gamepad integration are not provided by this bridge.

From the repository root, with its pinned Rust/Zig tools and QEMU installed:

```sh
python3 dross/desktop/ladybird/shell/test-vm.py --out /absolute/primary/results/ladybird-shell
```

This builds the native ARM64 library and a fixture using real session/windowd,
then boots a CPU-only VM. The fixture calls the frame export from C, checks
C/Rust ABI sizes/offsets, framebuffer pixels, actual presentation replies,
seat text, resizing, stale frames and title-bar close. It establishes shell
integration only. It does not establish a working Ladybird browser.

The runner shares `dross/toolchain/target` with other SDK tests; serialize it with
those tests. Rebuildable files also live under `ladybird/target/shell-host` and
`ladybird/target/shell-services`. Retain the evidence directory and remove the
build directories after their final consumer.
