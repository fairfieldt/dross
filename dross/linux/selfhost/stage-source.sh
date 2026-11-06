#!/bin/sh
# Copies this source, without build output, into target/selfhost/source/src with the kernel's and desktop's crates vendored,
# so a guest can build it with no network.
set -eu
cd "$(dirname "$0")/../.."
to=$PWD/target/selfhost/source
rm -rf "$to"
mkdir -p "$to/src"
(cd .. && tar --exclude=target --exclude=results -cf - dross driver) | tar -xf - -C "$to/src"
cd "$to/src/dross"
cargo vendor --locked --versioned-dirs --sync desktop/Cargo.toml vendor > "$to/vendor.toml"
cat "$to/vendor.toml" >> .cargo/config.toml
rm "$to/vendor.toml"
