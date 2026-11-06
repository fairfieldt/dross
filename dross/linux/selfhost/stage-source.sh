#!/bin/sh
# Copies this source, without build output, into target/selfhost/source/src with every workspace's crates vendored and the
# downloads the build would otherwise fetch, so a guest can build all of it with no network. Run after build-linux.sh and
# unix/build.py, which fetch those downloads and netstack3's upstream source.
set -eu
cd "$(dirname "$0")/../.."
here=$PWD
to=$here/target/selfhost/source
rm -rf "$to"
mkdir -p "$to/src"
(cd .. && tar --exclude=target --exclude=results --exclude=vendor-cache -cf - dross driver) | tar -xf - -C "$to/src"
cd "$to/src/dross"
mkdir -p unix/vendor-cache unix/target target/alpine netstack3/target ../.cargo
# The same test keys as this machine's, so an image built from this source differs from one built here only where the build does.
cp "$here"/unix/target/test-hostkey* "$here"/unix/target/test-client* "$here"/unix/target/test-stranger* unix/target/
cp "$here"/unix/vendor-cache/* unix/vendor-cache/
cp "$here"/target/alpine/*.tar.gz target/alpine/
python3 -I "$here/netstack3/prepare.py"
cp -R "$here/netstack3/target/upstream" netstack3/target/
python3 -I netstack3/prepare.py --offline
cd ..
cargo vendor --manifest-path dross/Cargo.toml --locked --versioned-dirs -s driver/Cargo.toml -s dross/desktop/Cargo.toml \
    -s dross/unix/Cargo.toml -s dross/linux/posixtest/Cargo.toml -s dross/netstack3/Cargo.toml vendor > /dev/null
cat > .cargo/config.toml <<'CONF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
CONF
