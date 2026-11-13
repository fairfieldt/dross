// SPDX-License-Identifier: GPL-2.0-only
//! The J413 speaker model process. With a `feedback` channel from the audio
//! owner it serves model decisions; without one it runs its CPU qualification.
//! It has no device, audio output or volume-unlock capability.
#[cfg(target_os = "dross")]
extern crate dross_host;

fn main() {
    #[cfg(target_os = "dross")]
    dross_c_runtime::link();
    #[cfg(target_os = "dross")]
    if let Some(boot) = dross_host::take_bootstrap() {
        if let Some(feedback) = boot.handle("feedback") {
            serve(feedback);
        }
    }
    dross_speaker_model::qualify_model();
    dross_speaker_model::qualify_boundary();
    #[cfg(target_os = "dross")]
    dross_speaker_model::qualify_ipc();
}

/// One private channel from the owner: a setup message, then one frozen
/// read-only 4096-frame sense block per request. Any failure ends the process;
/// the owner then receives no decision and lets its kernel lease lapse.
#[cfg(target_os = "dross")]
fn serve(handle: dross_rt::Handle) -> ! {
    use apple_audio::feedback as fb;
    let channel = unsafe { dross_rt::owned::Channel::from_raw(handle) };
    let deadline = dross_rt::deadline::Deadline::at_monotonic_ns(dross_rt::sys::clock() + 30_000_000_000);
    let setup = channel.receive(deadline).ok().and_then(|m| fb::decode_setup(m.bytes(), m.handle_count()).ok());
    let Some((epoch, origin, config)) = setup else {
        println!("speaker-model: setup refused");
        dross_rt::sys::exit(2);
    };
    let mut service = match dross_speaker_model::modeled_service(config, epoch, origin) {
        Ok(s) => s,
        Err(e) => {
            println!("speaker-model: model unavailable {e:?}");
            dross_rt::sys::exit(3);
        }
    };
    println!("speaker-model: serving epoch {epoch}, amp gains {:?} mB", config.amp_gain_mb());
    let mut served = 0u64;
    loop {
        if let Err(e) = service.serve_one(&channel) {
            println!("speaker-model: stopped after {served} decisions: {e:?}");
            dross_rt::sys::exit(if served > 0 { 0 } else { 4 });
        }
        served += 1;
    }
}
