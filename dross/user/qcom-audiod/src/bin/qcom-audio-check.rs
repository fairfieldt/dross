// SPDX-License-Identifier: GPL-2.0-only
//! Supplies a bounded test waveform over a channel. It never owns the ADSP.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Error, Handle,
    abi::{self, rights},
    bootstrap::Bootstrap,
    println, sys,
};
use qcom_audio::tone;

dross_rt::main!(run);

fn run(bootstrap: Handle) -> i32 {
    let result = Bootstrap::read(bootstrap).and_then(|boot| {
        if boot.value_u64("vm") == Some(1) {
            return vm::check();
        }
        let clip = boot.handle("clip").ok_or(Error::BadHandle)?;
        let memory = sys::mem_create(tone::MAPPING_BYTES as u64, 0)?;
        let result = send_clip(clip, memory);
        sys::close(memory)?;
        result
    });
    match result {
        Ok(()) => 0,
        Err(error) => {
            println!("qcom-audio-check: FAIL {error:?}");
            1
        }
    }
}

fn send_clip(clip: Handle, memory: Handle) -> sys::Result<()> {
    let mut pcm = [0u8; 4096];
    for offset in (0..tone::PCM_BYTES).step_by(pcm.len()) {
        let count = pcm.len().min(tone::PCM_BYTES - offset);
        tone::pcm_at_peak(offset, &mut pcm[..count], tone::PEAK_TFA9894)
            .map_err(|_| Error::InvalidArgs)?;
        sys::raw(
            abi::sys::MEM_WRITE,
            [
                memory.0 as u64,
                offset as u64,
                pcm.as_ptr() as u64,
                count as u64,
                0,
                0,
            ],
        )?;
    }
    let snapshot = sys::dup(memory, rights::READ | rights::TRANSFER)?;
    if let Err(error) = sys::channel_write(clip, &[1], &[snapshot]) {
        let _ = sys::close(snapshot);
        return Err(error);
    }
    Ok(())
}

#[path = "../../../../../driver/qcom-audio/tests/support/adsp_peer.rs"]
mod peer;
#[path = "../vm.rs"]
mod vm;
