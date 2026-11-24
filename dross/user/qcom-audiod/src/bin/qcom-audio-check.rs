// SPDX-License-Identifier: GPL-2.0-only
//! Test-tone client using Oscar's ordinary playback endpoint.
#![no_std]
#![no_main]

extern crate alloc;

use audiod::playback::{self, Wrote};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, deadline::Duration, println, sys, thread};
use qcom_audio::tone;

dross_rt::main!(run);

fn run(handle: Handle) -> i32 {
    let result = Bootstrap::read(handle).and_then(send);
    if let Err(error) = result {
        println!("qcom-audio-check: FAIL {error:?}");
        return 1;
    }
    0
}

fn send(boot: Bootstrap) -> sys::Result<()> {
    #[cfg(feature = "vm-fixture")]
    if boot.value_u64("denials") == Some(1) {
        return denials();
    }
    let mut audio = playback::from_bootstrap(&boot).ok_or(Error::BadHandle)?;
    let trials = boot.value_u64("trials").unwrap_or(1);
    for episode in 0..trials {
        let mut period = [0u8; tone::PERIOD_BYTES];
        let until = sys::after_ms(7000);
        let peak = if episode == 0 {
            tone::PEAK
        } else {
            tone::PEAK / 2
        };
        for offset in (0..tone::PCM_BYTES).step_by(period.len()) {
            tone::pcm_at_peak(offset, &mut period, peak).map_err(|_| Error::InvalidArgs)?;
            loop {
                if sys::clock() >= until {
                    return Err(Error::TimedOut);
                }
                match audio.write(&period)? {
                    Wrote::Queued(_) => break,
                    Wrote::Dropped(_) | Wrote::Full(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        println!(
            "qcom-audio-check: queued clip {} via audio broker",
            episode + 1
        );
        let name = if episode == 0 { "episode1" } else { "episode2" };
        let done = boot.handle(name).ok_or(Error::BadHandle)?;
        let mut bytes = [0; 16];
        let (count, handles) = sys::channel_read(done, &mut bytes, &mut [], sys::after_ms(10_000))?;
        if count == 0 || handles != 0 {
            return Err(Error::InvalidArgs);
        }
    }
    if trials > 1 && audio.recovered != 1 {
        return Err(Error::InvalidArgs);
    }
    if trials > 1 {
        println!("qcom-audio-check: PASS playback client reconnected after owner loss");
        let done = boot.handle("done").ok_or(Error::BadHandle)?;
        sys::channel_write(done, &[1], &[])?;
    }
    Ok(())
}

#[cfg(feature = "vm-fixture")]
fn denials() -> sys::Result<()> {
    use dross_rt::abi::adsp_playback as op;
    let mem = sys::mem_create(4096, 0)?;
    let call = |op, a, b, c| sys::adsp_playback(mem, op, a, b, c);
    assert_eq!(call(op::BEGIN, 0, 0, 0), Err(Error::WrongType));
    assert_eq!(call(op::RETAINED, 0, 0, 0), Err(Error::WrongType));
    assert_eq!(
        call(op::TX, 1, op::FRAME_MAX + 8, 0),
        Err(Error::InvalidArgs)
    );
    assert_eq!(
        call(op::PCM, 1, op::PCM_CHUNK_MAX + 4, 0),
        Err(Error::InvalidArgs)
    );
    assert_eq!(call(op::FINISH, 1, 0, 0), Err(Error::InvalidArgs));
    assert_eq!(
        sys::adsp_playback(Handle(0), op::BEGIN, 0, 0, 0),
        Err(Error::BadHandle)
    );
    assert_eq!(
        sys::raw(155, [mem.0 as u64, 0, 0, 0, 0, 0]),
        Err(Error::NotSupported)
    );
    sys::close(mem)?;
    println!("qcom-audio-check: PASS denied ADSP grants and retired syscall");
    Ok(())
}
