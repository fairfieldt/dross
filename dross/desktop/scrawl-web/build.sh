#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo rustc --locked --release --target wasm32-unknown-unknown -p oscar-scrawl-web -- -C strip=debuginfo
out=target/scrawl-web
mkdir -p "$out"
cp target/wasm32-unknown-unknown/release/oscar_scrawl_web.wasm scrawl-web/index.html scrawl-web/scrawl.js "$out/"
printf 'Built %s/%s\n' "$(pwd)" "$out"
