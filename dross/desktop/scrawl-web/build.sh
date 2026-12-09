#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo rustc --locked --release --target wasm32-unknown-unknown -p oscar-scrawl-web -- -C strip=debuginfo
out=target/scrawl-web
mkdir -p "$out"
# Webb3's existing download host serves HTML and generic binary files with nosniff;
# script MIME is not supported there. Inline our own audited module in the entry
# point and use a content-addressed WASM file so the stable HTML can be swapped
# atomically without ever referencing bytes from an earlier build.
python3 - "$out" <<'PY'
import hashlib, pathlib, sys
out = pathlib.Path(sys.argv[1])
wasm = pathlib.Path('target/wasm32-unknown-unknown/release/oscar_scrawl_web.wasm').read_bytes()
name = 'oscar_scrawl_web-' + hashlib.sha256(wasm).hexdigest() + '.wasm'
(out / name).write_bytes(wasm)
module = pathlib.Path('scrawl-web/scrawl.js').read_text().replace('./oscar_scrawl_web.wasm', './' + name)
assert '</script' not in module.lower()
html = pathlib.Path('scrawl-web/index.html').read_text()
needle = '<script type="module" src="./scrawl.js"></script>'
assert html.count(needle) == 1
(out / 'index.html').write_text(html.replace(needle, '<script type="module">\n' + module + '\n</script>'))
print(name)
PY
printf 'Built %s/%s\n' "$(pwd)" "$out"
