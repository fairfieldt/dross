//! Init supplies one System telemetry slot and a registrar restricted to desktop/telemetry.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{vec, vec::Vec};
use dross_abi::telemetry::{MAX_BYTES, SAMPLE, SERVICE};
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

dross_rt::main!(main, stack = 32 << 10);

const MAX_CLIENTS: usize = 8;
const SAMPLE_NS: u64 = 900_000_000;
const REQUEST_NS: u64 = 500_000_000;
const READY: u64 = 1;

struct Client {
    channel: OwnedHandle,
    next_request: u64,
}

fn main(boot: Handle) -> i32 {
    let bootstrap = Bootstrap::read(boot).expect("telemetryd bootstrap");
    let _ = sys::close(boot);
    let mut service = Service::from(&bootstrap);
    let _ = service.handoff();
    let resource = bootstrap.handle("sample").expect("telemetry slot");
    let admin = bootstrap.handle("registrar").expect("telemetry registrar");
    // SAFETY: init supplied this end to this run, which is its only reader.
    let admin = unsafe { OwnedHandle::from_raw(admin) };
    let mut registrar = if service.start() > 1 {
        directory::Client::resumed(admin)
    } else {
        directory::Client::new(admin)
    };
    let (provider, remote) = Channel::pair().expect("telemetry provider");
    let provider = provider.into_untyped();
    registrar
        .register(
            SERVICE,
            schema::PROTOCOL_TELEMETRY,
            directory::ENDPOINT_RIGHTS,
            remote.into_untyped(),
            Deadline::from_now(Duration::from_secs(5)),
        )
        .expect("register telemetry provider");

    let notify = sys::notify_create().expect("telemetry notification");
    let provider_raw = provider.as_handle().as_raw();
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, notify, READY).expect("bind telemetry stop");
    }
    let mut clients: Vec<Client> = Vec::with_capacity(MAX_CLIENTS);
    let mut bytes = vec![0; MAX_BYTES];
    let mut length = 0;
    let mut next_sample = 0;
    println!("telemetryd: serving snapshots");
    loop {
        if service.stop_requested() {
            drop(clients);
            drop(provider);
            let _ = service.stopped(&[], &[]);
            return 0;
        }

        // One request per client per turn. Rebinding notes any requests still queued before sleeping again.
        clients.retain_mut(|client| {
            let raw = client.channel.as_handle().as_raw();
            let mut request = [0; SAMPLE.len()];
            match sys::channel_read(raw, &mut request, &mut [], 0) {
                Err(Error::ShouldWait | Error::TimedOut) => {}
                Ok((count, 0)) if count == SAMPLE.len() && &request == SAMPLE => {
                    let now = sys::clock();
                    if now < client.next_request {
                        return false;
                    }
                    client.next_request = now.saturating_add(REQUEST_NS);
                    if now >= next_sample {
                        let args = [
                            resource.0 as u64,
                            bytes.as_mut_ptr() as u64,
                            MAX_BYTES as u64,
                            0,
                            0,
                            0,
                        ];
                        length =
                            sys::raw(dross_abi::sys::SYSTEM_TELEMETRY, args).unwrap_or(0) as usize;
                        next_sample = now.saturating_add(SAMPLE_NS);
                    }
                    if sys::channel_write(raw, &bytes[..length], &[]).is_err() {
                        return false;
                    }
                }
                _ => return false,
            }
            sys::channel_bind(raw, notify, READY).is_ok()
        });
        // Bound broker handoffs too, so clients and the stop request get a turn during a burst of connections.
        for _ in 0..MAX_CLIENTS {
            let message = match owned::receive(provider.as_handle(), Deadline::IMMEDIATE) {
                Ok(message) => message,
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(_) => return 1,
            };
            let Ok(offer) = directory::decode_offer(message) else {
                continue;
            };
            let accepted = offer.protocol == schema::PROTOCOL_TELEMETRY
                && clients.len() < MAX_CLIENTS
                && sys::channel_bind(offer.endpoint.as_handle().as_raw(), notify, READY).is_ok();
            let status = if accepted {
                schema::STATUS_OK
            } else {
                schema::STATUS_UNAVAILABLE
            };
            let Ok(reply) = directory::offer_reply(offer.id, status) else {
                return 1;
            };
            if owned::try_send(provider.as_handle(), reply).is_err() {
                return 1;
            }
            if accepted {
                clients.push(Client {
                    channel: offer.endpoint,
                    next_request: 0,
                });
            }
        }
        if sys::channel_bind(provider_raw, notify, READY).is_err() {
            return 1;
        }
        let _ = sys::notify_wait(notify, u64::MAX);
    }
}
