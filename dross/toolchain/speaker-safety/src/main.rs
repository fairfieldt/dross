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
    use dross_rt::deadline::Deadline;
    let channel = unsafe { dross_rt::owned::Channel::from_raw(handle) };
    // One protection epoch at a time. The owner's setup starts one, always from
    // the upstream warm-start estimate; when the owner stops answering (it
    // stopped or was restarted), the epoch ends and its next setup starts another.
    let mut current = None;
    let mut served = 0u64;
    loop {
        let deadline = match &current {
            Some(s) => match fb::service::Service::deadline(s) {
                Ok(d) => d,
                Err(_) => u64::MAX,
            },
            None => dross_rt::sys::clock().saturating_add(3_600_000_000_000),
        };
        let message = match channel.receive(Deadline::at_monotonic_ns(deadline)) {
            Ok(m) => m,
            Err(dross_rt::Error::PeerClosed) => {
                println!("speaker-model: owner channel closed after {served} decisions");
                dross_rt::sys::exit(0);
            }
            Err(_) => {
                if current.take().is_some() {
                    println!("speaker-model: epoch ended after {served} decisions: no request in time");
                }
                continue;
            }
        };
        if let Ok((epoch, origin, config)) = fb::decode_setup(message.bytes(), message.handle_count()) {
            match dross_speaker_model::modeled_service(config, epoch, origin) {
                Ok(s) => {
                    println!("speaker-model: serving epoch {epoch}, amp gains {:?} mB", config.amp_gain_mb());
                    current = Some(s);
                    served = 0;
                }
                Err(e) => {
                    println!("speaker-model: model unavailable {e:?}");
                    current = None;
                }
            }
            continue;
        }
        // A request with no epoch (a stopped owner's last one) is dropped unanswered.
        if let Some(s) = current.as_mut() {
            match s.serve_message(&channel, message) {
                Ok(()) => served += 1,
                Err(e) => {
                    println!("speaker-model: epoch stopped after {served} decisions: {e:?}");
                    current = None;
                }
            }
        }
    }
}
