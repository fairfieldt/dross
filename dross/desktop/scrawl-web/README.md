# Scrawl in a browser

The shared Scrawl editor, Oscar toolkit, text shaping/rasterizer, bundled fonts, Markdown model and spelling dictionary are compiled to WebAssembly. The browser hosts Oscar windows in canvases, with a native text input for keyboard/IME and browser file/clipboard APIs. No document server, web editor fork or JavaScript framework is required.

From the desktop workspace:

```sh
rustup target add wasm32-unknown-unknown
./scrawl-web/build.sh
python3 -m http.server 8765 --directory target/scrawl-web
```

Visit `http://localhost:8765/index.html`. To deploy, serve `target/scrawl-web/index.html` and the content-addressed `oscar_scrawl_web-*.wasm` it names together in any static directory (HTTPS recommended for clipboard). The script is bundled into the HTML to work with the existing Webb3 downloads host’s MIME and `nosniff` rules. The WASM is immutable; replace the HTML only after publishing and verifying the named WASM. URLs are relative; no SPA rewrite is required. The compiled asset includes fonts and the dictionary. The build strips debug info; HTTP gzip/Brotli is recommended.

- Open (Ctrl/Cmd+O) imports a local UTF-8 Markdown or text file using the browser's picker. Files cannot be read using their original paths. Unsaved changes are confirmed before replacing a document.
- Save (Ctrl/Cmd+S) initiates a Markdown download; Save As asks for a filename and downloads a new copy. It does not overwrite the original file, and browsers may rename or block downloads. Reopen the downloaded file to continue editing later. The app considers the document saved once the download has started; check that it completed in the browser.
- The Markdown source pane, formatting, keyboard editing and undo remain the shared editor. Clipboard uses browser copy/cut/paste events for keyboard shortcuts and the asynchronous Clipboard API where available. Clipboard permissions vary by browser. Native text and composition events feed Oscar's text and preedit interfaces.
- The page runs locally after the assets load; no document contents are sent to a server. Changes live in memory: the browser warns before leaving with unsaved changes, but there is no persistent autosave, backup or custom dictionary storage. Saving and reopening are the persistence path. Relative images and automatically copying local assets are not supported. The canvas layout currently needs a desktop-sized viewport (minimum 760 pixels); browser accessibility/virtual-keyboard integration is limited.

## Acceptance

With Node, Playwright and matching Chromium/WebKit browser binaries installed, run:

```sh
node scrawl-web/acceptance.cjs http://localhost:8765/index.html
```

If Playwright is not installed in this workspace, set `PLAYWRIGHT_MODULE` to the installed package's directory. The test uses the actual browser file chooser, keyboard and download event, checks downloaded bytes and reopens them in both engines. Shared editor regression tests: `cargo test --locked -p oscar-scrawl -p oscar-ui`.
