# Stock tailscaled on a private tailnet

`run.sh [direct|derp] [dross|linux]` tests the tailscaled that `desktop/tools/ship.py` stages: login, the map, DERP, WireGuard,
SOCKS5 to a peer, inbound SSH to Dropbear, a restart, a reboot with only what's on the disk, and a native program fetching over TLS
through the proxy. Run it after changing the Tailscale version it pins, with `ship.py`.

Everything runs in two KVM guests joined only by a QEMU socket link on this machine's loopback, with no other network. The peer
guest runs Tailscale's `testcontrol`, a relay and STUN. tailscale and tailscaled never run on the host. Keys and certificates
are made in `target/tailnet/` for this link alone.

Before it: `./build-linux.sh` and `unix/build.sh`. It replaces the staged Unix root with one holding its test keys.
