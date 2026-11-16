// SPDX-License-Identifier: GPL-2.0-only
//! `phone-vibrad`: the phone's vibration service. It holds the vibration grant (`resource/qcom-vibra-control`,
//! `PmicControl` profile 2: the PMI8998 haptics' buffer-mode registers, never its voltage) and serves
//! `vibration/control` through the broker: one pulse per request (`phone_vibrad::Request`), started, timed and
//! stopped here with `qcom_spmi::controls::vibra_pulse`, at least `GAP_NS` apart. It never vibrates on its own.
//!
//! It runs as an init `service`: at start it switches the module off, in case an earlier run stopped mid-pulse, and on
//! init's stop request it exits; the module is off between pulses, so there is nothing to hand over.
//!
//! Bootstrap: `services` (a broker admin connection), `resource/qcom-vibra-control`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Channel, OwnedHandle},
    println,
    protocol::{directory, schema},
    service::Service,
    sys,
};
use phone_vibrad::{Pacing, Request, SERVICE, Status, reply};
use qcom_pmic::Control;
use qcom_spmi::controls;
dross_rt::main!(run);

const MAX_CLIENTS: usize = 8;

struct Motor {
    control: Control,
    pacing: Pacing,
    /// Never signalled: a bounded sleep for the pulse's length.
    timer: Handle,
}

impl Motor {
    fn answer(&mut self, bytes: &[u8], handles: usize) -> [u8; phone_vibrad::BYTES] {
        let request = match Request::decode(bytes, handles) {
            Ok(r) => r,
            Err(status) => return reply(status, [0; 3]),
        };
        if !self.pacing.admits(sys::clock()) {
            return reply(Status::TooSoon, [0; 3]);
        }
        let timer = self.timer;
        let result = controls::vibra_pulse(&mut self.control, request.sample(), request.ms as u32, |ms| {
            let _ = sys::notify_wait(timer, sys::after_ms(ms as u64));
        });
        self.pacing.ended(sys::clock());
        match result {
            Ok((_, after)) => reply(Status::Done, [after.status, after.enable, after.play]),
            Err(e) => {
                println!("phone-vibrad: pulse {} ms failed: {e:?}", request.ms);
                reply(Status::Failed, [0; 3])
            }
        }
    }
}

fn register(services: Handle) -> Result<OwnedHandle, Error> {
    // SAFETY: the bootstrap's handle, used only here.
    let mut admin = directory::Client::new(unsafe { OwnedHandle::from_raw(services) });
    let (ours, theirs) = Channel::pair().map_err(|_| Error::NoMemory)?;
    admin
        .register(SERVICE, schema::PROTOCOL_VIBRATION_CONTROL, directory::ENDPOINT_RIGHTS, theirs.into_untyped(),
            Deadline::from_now(Duration::from_secs(10)))
        .map_err(|_| Error::NotFound)?;
    // The admin connection stays open for as long as the service exists.
    core::mem::forget(admin);
    Ok(ours.into_untyped())
}

fn run(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("phone-vibrad: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    let (Some(services), Some(grant)) = (boot.handle("services"), boot.handle("resource/qcom-vibra-control")) else {
        println!("phone-vibrad: needs services and resource/qcom-vibra-control");
        return 1;
    };
    let (Ok(timer), Ok(wake)) = (sys::notify_create(), sys::notify_create()) else {
        println!("phone-vibrad: no notification");
        return 1;
    };
    let mut motor = Motor { control: Control(grant), pacing: Pacing::default(), timer };
    // An earlier run may have stopped mid-pulse.
    if let Err(e) = controls::vibra_stop(&mut motor.control) {
        println!("phone-vibrad: the motor did not switch off: {e:?}");
        return 1;
    }
    let provider = match register(services) {
        Ok(p) => p,
        Err(e) => {
            println!("phone-vibrad: {SERVICE} not registered: {e:?}");
            return 1;
        }
    };
    let _ = sys::channel_bind(provider.as_handle().as_raw(), wake, 1);
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 1);
    }
    println!("phone-vibrad: serving {SERVICE} (run {})", service.start());
    let mut clients: Vec<OwnedHandle> = Vec::new();
    loop {
        if service.stop_requested() {
            return 0;
        }
        while let Ok(message) = owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let room = clients.len() < MAX_CLIENTS;
            let status = if room { 0 } else { schema::STATUS_UNAVAILABLE };
            if room {
                let _ = sys::channel_bind(offer.endpoint.as_handle().as_raw(), wake, 1);
                clients.push(offer.endpoint);
            }
            if let Ok(reply) = directory::offer_reply(offer.id, status) {
                let _ = owned::try_send(provider.as_handle(), reply);
            }
        }
        clients.retain(|client| {
            let raw = client.as_handle().as_raw();
            let mut bytes = [0u8; 16];
            let mut handles = [Handle(0); 4];
            loop {
                match sys::channel_read(raw, &mut bytes, &mut handles, 0) {
                    Ok((n, nh)) => {
                        for h in &handles[..nh] {
                            let _ = sys::close(*h);
                        }
                        if sys::channel_write(raw, &motor.answer(&bytes[..n], nh), &[]).is_err() {
                            return false;
                        }
                    }
                    Err(Error::ShouldWait | Error::TimedOut) => return true,
                    Err(_) => return false,
                }
            }
        });
        let _ = sys::notify_wait(wake, u64::MAX);
    }
}
