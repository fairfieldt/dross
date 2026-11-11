#![no_std]
#![allow(dead_code)]
#[cfg(test)]extern crate std;
// These are model-harness linkage stubs, NOT integrated-kernel qualification.
mod cpu{pub fn index()->u32{0}}
mod time{pub fn now_ns()->u64{0}pub fn tick_hz()->u64{24_000_000}pub fn ticks_at_ns(ns:u64)->u64{(ns as u128*24_000_000/1_000_000_000)as u64}}
mod platform{pub fn ticks()->u64{0}}
mod generic_timer{pub fn arm_by(_:u64){}}
mod proposal{#[path="/Users/fairfieldt/.local/state/dross/worktrees/apple-m2-bringup-20261110/target/apple-m2/audio-cutoff/integration-v2/overlay/dross/kernel/src/platform/aarch64/audio_cutoff/core.rs"]pub mod core;
#[path="/Users/fairfieldt/.local/state/dross/worktrees/apple-m2-bringup-20261110/target/apple-m2/audio-cutoff/integration-v2/overlay/dross/kernel/src/platform/aarch64/audio_cutoff/admission.rs"]pub mod admission;
#[path="/Users/fairfieldt/.local/state/dross/worktrees/apple-m2-bringup-20261110/target/apple-m2/audio-cutoff/integration-v2/overlay/dross/kernel/src/platform/aarch64/audio_cutoff/low.rs"]pub mod low;
#[path="/Users/fairfieldt/.local/state/dross/worktrees/apple-m2-bringup-20261110/target/apple-m2/audio-cutoff/integration-v2/overlay/dross/kernel/src/platform/aarch64/audio_cutoff/gate.rs"]pub mod gate;
#[path="/Users/fairfieldt/.local/state/dross/worktrees/apple-m2-bringup-20261110/target/apple-m2/audio-cutoff/integration-v2/overlay/dross/kernel/src/platform/aarch64/audio_cutoff/native.rs"]pub mod native;}
