// SPDX-License-Identifier: GPL-2.0-or-later
//! Trusted two-renderer GPU-VM isolation acceptance. Success and failure both
//! park retaining all client channels and ordinary aliases until epoch reset.
#![no_std]
#![no_main]
extern crate alloc;

mod close_sequence;
#[path = "../src/payload.rs"]
mod payload;
mod shader_fixture;
#[path = "shader_isolation_vectors.rs"]
mod vectors;

dross_rt::main!(main);
fn main(boot: dross_rt::Handle) -> i32 {
    shader_fixture::run_isolation(boot)
}
