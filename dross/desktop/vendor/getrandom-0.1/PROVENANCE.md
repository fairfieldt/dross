# getrandom 0.1.16

From the crates.io release pinned by quake-wgpu/Cargo.lock. Original platform
implementations and MIT/Apache-2.0 licenses are retained. The dross backend calls
native RANDOM directly and returns an error if it cannot supply entropy. There
is no clock, counter, fixed-seed or /dev/urandom fallback. Cargo.toml adds only
the target-specific dross-rt dependency. The root cfg dispatcher selects this
backend for target_os=dross; host builds retain the upstream implementation.
