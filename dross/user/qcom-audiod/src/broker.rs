// SPDX-License-Identifier: GPL-2.0-only
//! The regular audio provider and mixer feed one finite qualification clip.
use alloc::vec::Vec;
use audiod::provider::Provider;
use dross_rt::{Error, Handle, println, sys};
use qcom_audio::tone;

pub fn collect(admin: Handle, resumed: bool) -> sys::Result<(Provider, Vec<u8>)> {
    let wake = sys::notify_create()?;
    let mut provider = Provider::register(admin, resumed, wake, 1)?;
    let mut pcm = Vec::new();
    pcm.try_reserve_exact(tone::PCM_BYTES)
        .map_err(|_| Error::NoMemory)?;
    let mut period = [0; tone::PERIOD_BYTES];
    let until = sys::after_ms(3500);
    while pcm.len() < tone::PCM_BYTES {
        if sys::clock() >= until {
            return Err(Error::TimedOut);
        }
        provider.serve();
        let chunk = period.len().min(tone::PCM_BYTES - pcm.len());
        let frames = provider.mix_s16(&mut period[..chunk]);
        let live = &mut period[..frames * audiod::FRAME_BYTES as usize];
        limit_volume(live);
        pcm.extend_from_slice(live);
        if frames == 0 {
            let _ = sys::notify_wait(wake, sys::after_ms(10).min(until));
        }
    }
    println!("qcom-audiod: broker supplied {} PCM frames", pcm.len() / 4);
    Ok((provider, pcm))
}

/// Apply the handset's fixed peak limit to the mixed PCM. The kernel checks
/// the same bound on the private DMA copy.
fn limit_volume(pcm: &mut [u8]) {
    for sample in pcm.chunks_exact_mut(2) {
        let signed = i32::from(i16::from_le_bytes([sample[0], sample[1]]));
        let limited = (signed * i32::from(tone::PEAK_TFA9894) / 32768) as i16;
        sample.copy_from_slice(&limited.to_le_bytes());
    }
}
