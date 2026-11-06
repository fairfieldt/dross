#!/bin/sh
# Builds all of dross from /src, as a host would, with no network; fails at the first step that fails.
#   whole.sh [STEP...]      only those steps: tools, mkroot and build-all.sh's
export PATH=/work/bin:/usr/local/bin:/opt/zig:/usr/bin:/bin:/usr/sbin:/sbin HOME=/work TMPDIR=/work/tmp CARGO_HOME=/work/cargo CARGO_TERM_COLOR=never
mkdir -p /work/bin /work/tmp
cat > /work/bin/cargo <<'SH'
#!/bin/sh
# What rustup does with netstack3/rust-toolchain.toml.
case $PWD in
*/netstack3|*/netstack3/*) PATH=/opt/nightly/bin:$PATH exec /opt/nightly/bin/cargo "$@" ;;
esac
exec /usr/local/bin/cargo "$@"
SH
chmod +x /work/bin/cargo
# build-linux.sh links musl programs with rust-lld. On a musl host Cargo uses that for proc macros too, which need the shared C
# library; rustc gives rust-lld only its own library directory.
for lib in /usr/lib/libgcc_s.so.1 /usr/lib/libc.so; do
    ln -sf "$lib" "/usr/local/lib/rustlib/x86_64-unknown-linux-musl/lib/$(basename "$lib" .1)"
done
# The most memory in use, every 5 s.
(
    peak=0
    while :; do
        used=$(free -k | awk 'NR==2 { print $3 }')
        if [ "${used:-0}" -gt "$peak" ]; then
            peak=$used
            echo "$peak" > /work/peak-memory
        fi
        sleep 5
    done
) &
trap 'kill $!; echo "WHOLE peak memory: $(cat /work/peak-memory) KiB"; df -k /; sync' EXIT
cd /src/dross || exit 1
tools() {
    rustc -vV && /opt/nightly/bin/rustc -vV && (cd netstack3 && cargo -V) && zig version && zig env && make --version && python3 --version &&
        cc --version && patch --version && mkfs.ext4 -V && rm -f /work/tmp/key* && ssh-keygen -q -t ed25519 -N '' -f /work/tmp/key
}
mkroot() {
    rm -f /work/tmp/root.img
    # mkroot.py wants them in one directory, and Alpine keeps them in two.
    mkdir -p /work/e2fsprogs
    ln -sf /usr/sbin/debugfs /sbin/mkfs.ext4 /sbin/e2fsck /work/e2fsprogs/
    E2FSPROGS=/work/e2fsprogs python3 linux/mkroot.py /work/tmp/root.img 256 target/linux/rootfs.tar && e2fsck -fn /work/tmp/root.img
}
for s in ${*:-tools linux unix stage esp image mkroot}; do
    case $s in
    tools|mkroot) echo "WHOLE $s: start"; "$s" || { echo "WHOLE $s: failed with $?"; exit 1; }; echo "WHOLE $s: ok" ;;
    *) linux/selfhost/build-all.sh "$s" || { echo "WHOLE $s: failed with $?"; exit 1; } ;;
    esac
done
echo "WHOLE: done"
