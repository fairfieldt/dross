The shell draws Oscar controls around an engine-owned page. It has no Servo dependency or window clipboard authority.

`Chrome::set_tabs` accepts snapshots with stable tab IDs; actions request real navigation, activation or closing from the engine. URL/title callbacks update those snapshots. Address edits remain intact during callbacks, and a submitted address remains visible until the real URL changes. A new tab selects its address after the runtime reports the new active ID.

The window is at least 440×180. Chrome occupies the first 88 pixels; an 800×600 window has an 800×512 page viewport. `compose` accepts only an exact viewport-sized top-down RGBA page frame. Pointer capture preserves a page's release when dragging over chrome; `page_text_state` translates its caret back to window coordinates.

The owner pumps `event` and `tick` with its monotonic nanosecond clock, executes `Effects.commands` through the real window, and applies `actions`/`page_events` to the actual engine. It waits until `next_timer` or a native event. `BrowserWindow::present_xrgb` retains the existing FrameDone barrier.

Clipboard reads are asynchronous. The runtime serializes all page/address reads, retains canceled wire requests until drained, and routes only a matching reply to `Event::Clipboard`. Failures and focus/tab changes cancel pending editor paste without fabricated text. Restoring a cached page cursor on page pointer events complements the shell's cursor restoration when reentering chrome.

Text uses the existing TextArea and TabBar controls. Supply a TextSystem registered from the same verified immutable font snapshots as the engine through `register_owned`; no ambient fonts or leaked buffers are needed.

Host checks use the existing browser workspace and desktop package pins:

```sh
cargo test --manifest-path dross/desktop/Cargo.toml -p oscar-browser-shell --locked --offline
cargo test --manifest-path dross/desktop/Cargo.toml -p oscar-text --lib owned_font_tests --locked --offline
```
