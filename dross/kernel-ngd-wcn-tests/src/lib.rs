// SPDX-License-Identifier: GPL-2.0-only
//! Host runner for the kernel's WCN NGD module: `cargo test` here compiles
//! `kernel/src/platform/aarch64/qcom_ngd_wcn.rs` and runs its own tests. The module touches no
//! hardware and no kernel item other than `dross_abi::Error`, which is why it can run on the host.
extern crate alloc;

#[path = "../../kernel/src/platform/aarch64/qcom_ngd_wcn.rs"]
mod qcom_ngd_wcn;
