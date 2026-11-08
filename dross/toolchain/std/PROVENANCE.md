# Rust standard library overlay

The overlay is applied to Rust 1.99.1, compiler commit
`58cf8f9c35b355199727627d07ae34a4e2846d67`, installed with rust-src.
Upstream sources: https://github.com/rust-lang/rust/tree/58cf8f9c35b355199727627d07ae34a4e2846d67/library

`src/sys/net/connection/dross.rs` retains upstream unsupported TCP definitions.
`src/sys/time/dross.rs` adapts upstream `src/sys/time/unsupported.rs`'s duration
representation and checked arithmetic. It is available under upstream's MIT or
Apache-2.0 license; see LICENSE-MIT. The remaining overlay files are new dross
platform code under the repository's MIT license. Prepared copies of upstream
sources and their dependency sources are build output, not vendored here.
