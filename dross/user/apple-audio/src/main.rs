// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("audio bootstrap");
    // Init's `service` line: a stop request ends this run (DRIVER-RESTART.md).
    let mut supervisor = dross_rt::service::Service::from(&boot);
    match apple_audio::native::Owner::from_bootstrap(&boot) {
        Ok(mut owner) => {
            if let Some(jack) = boot.handle("jack") {
                if let Err(e) = owner.attach_jack(jack) {
                    dross_rt::println!("audio: headphone reset capsule refused {e:?}");
                }
            }
            match (boot.handle("playback"), boot.handle("cutoff")) {
                (Some(playback), Some(cutoff)) => match boot.handle("model") {
                    Some(model) => {
                        use audiod::stream::Endpoint;
                        let services = boot
                            .handles
                            .iter()
                            .filter_map(|(name, h)| match name.as_str() {
                                n if n.starts_with("stream") => Some((*h, Endpoint::Stream)),
                                "control" => Some((*h, Endpoint::Control)),
                                "factory" => Some((*h, Endpoint::Factory)),
                                _ => None,
                            })
                            .collect();
                        // `@x=services`: the broker admin connection `audio` is registered on, for the programs'
                        // connections (audiod::factory); registered once the speakers serve.
                        let service = apple_audio::native::Service::new(services, boot.handle("services"));
                        let exit = owner.speaker_lease(cutoff, playback, model, service, &mut supervisor);
                        if exit {
                            return 0;
                        }
                        // Setup refused: keep custody until init asks this run to stop.
                        if supervisor.supervised() {
                            while !supervisor.stop_requested() {
                                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
                            }
                            return 0;
                        }
                    }
                    None => dross_rt::println!("audio: speaker lease needs the model channel"),
                },
                (Some(descriptor), None) => owner.silent_transport(descriptor),
                (None, Some(descriptor)) => owner.muted_inventory(descriptor),
                (None, None) => owner.inventory(),
            }
            owner.retain()
        }
        Err(error) => {
            dross_rt::println!("audio: bootstrap unavailable {error:?}; retaining epoch");
            loop {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
            }
        }
    }
}
