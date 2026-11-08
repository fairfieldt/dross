# Source and license

Original source: https://github.com/id-Software/Quake
commit bf4ac424ce754894ac8f1dae6a3981954bc9852d (2012-01-31).
`vendor/WinQuake` contains the unchanged source/header subset enumerated by
sources.txt plus original license and generated QuakeC layout headers. The
original engine is GPL-2.0-or-later; vendor/WinQuake/LICENSE.txt retains its
license. No game assets are included.

Dedicated source selection and compatibility patches were reused from
https://github.com/0xBrsm/NexQuake at
f9fd869074f13f3ad6aad55dca95427f8935027e (2026-10-03).
The files under patches/ retain those patch comments and GPL-3.0-only license
in patches/LICENSE.txt. `port-net_udp.c.patch` comes from that repository's
server port. No relay, WebSocket or browser service code is included.

The combined dedicated executable is GPL-3.0-only. It is a separate process
communicating over the original Quake UDP protocol with the MIT wgpu client.
All source required to build this port, including scripts and lifecycle
adapter, is distributed here under GPL-3.0-only.

prepare.py applies the retained patches in build output, then makes explicit
Oscar adaptations: standard POSIX declarations, explicit bind address,
64MB heap, permanent-hunk lifetime for temporary QuakeC strings, deterministic
build text, renamed entry point, ready callback and graceful-stop hooks.
The UDP accept readiness check uses POSIX poll instead of FIONREAD, matching
Oscar's socket readiness interface without requiring a byte-count ioctl.
Socket initialization failures identify the POSIX operation and errno.
platform/lifecycle.c installs signal handlers and an atomic stop flag.
src/main.rs implements bootstrap/ready/control channels. Dedicated mode is
mandatory. Null video/audio/platform drivers satisfy the original engine's
coupled symbols without creating a renderer or opening GPU libraries.

The transport's control protocol number is3; its actual Quake game protocol
is15. The server keeps the original singleplayer gameplay with deathmatch0,
coop0 and one client.
