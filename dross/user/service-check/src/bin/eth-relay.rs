//! eth-relay: an Ethernet link provider (unix/ethernet/PROTOCOL.md, OETH) in front of another, run as an init
//! `service`, for VM tests of what netd does when its link's driver restarts (DRIVER-RESTART.md, "Clients
//! reconnect"). It forwards every packet between `@upstream` (the driver) and `@client` (netd) unchanged.
//!
//! The driver sends its Info once, first; this keeps it and hands it to its next run, which sends it to the client
//! again before anything else, as a restarted NIC driver does. That fresh Info is the client's sign of a new run.
//! Both channels are init's, so they stay open across the restart and nothing in flight on them is lost.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, service::{Reader, Service, Writer}, sys};
dross_rt::main!(main);

const MAX_PACKET: usize = 8 + 1514;
const HANDOFF: u64 = 1;

fn is_info(packet: &[u8]) -> bool {
    packet.len() >= 8 && packet[..4] == *b"OETH" && packet[6..8] == [1, 0]
}

/// Every packet waiting on `from` to `to`, unchanged; the driver's Info is kept in `info`. False once either end
/// has gone.
fn pump(from: Handle, to: Handle, info: &mut alloc::vec::Vec<u8>, keep_info: bool) -> bool {
    let mut packet = [0u8; MAX_PACKET];
    for _ in 0..64 {
        match sys::channel_read(from, &mut packet, &mut [], 0) {
            Ok((n, 0)) => {
                if keep_info && is_info(&packet[..n]) {
                    info.clear();
                    info.extend_from_slice(&packet[..n]);
                }
                // A full client queue drops the frame, as a NIC's ring would: TCP retransmits.
                match sys::channel_write(to, &packet[..n], &[]) {
                    Ok(()) | Err(dross_rt::Error::ShouldWait) => {}
                    Err(_) => return false,
                }
            }
            Ok(_) => return false,
            Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => return true,
            Err(_) => return false,
        }
    }
    true
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("eth-relay bootstrap");
    let mut service = Service::from(&b);
    let (Some(upstream), Some(client)) = (b.handle("upstream"), b.handle("client")) else {
        println!("eth-relay: needs @upstream and @client");
        return 1;
    };
    let mut info = alloc::vec::Vec::new();
    if let Some(handoff) = service.handoff() {
        let mut r = Reader::new(&handoff);
        if r.u64() == Some(HANDOFF) {
            if let Some(kept) = r.bytes() {
                info.extend_from_slice(kept);
            }
        }
    }
    if info.is_empty() {
        let mut packet = [0u8; MAX_PACKET];
        match sys::channel_read(upstream, &mut packet, &mut [], sys::after_ms(15_000)) {
            Ok((n, 0)) if is_info(&packet[..n]) => info.extend_from_slice(&packet[..n]),
            other => {
                println!("eth-relay: run {}: no Info from the driver ({other:?})", service.start());
                return 1;
            }
        }
        println!("eth-relay: run {}: the driver's Info", service.start());
    } else {
        println!("eth-relay: run {}: the last run's Info", service.start());
    }
    // First, on every run: the client's sign that its link's provider is new.
    if sys::channel_write(client, &info, &[]).is_err() {
        println!("eth-relay: the client has gone");
        return 1;
    }
    let notify = sys::notify_create().expect("notification");
    let _ = sys::channel_bind(upstream, notify, 1);
    let _ = sys::channel_bind(client, notify, 2);
    if let Some(stop) = service.stop_channel() {
        let _ = sys::channel_bind(stop, notify, 4);
    }
    loop {
        if service.stop_requested() {
            let mut w = Writer::default();
            w.u64(HANDOFF).bytes(&info);
            let _ = service.stopped(&w.bytes, &w.handles);
            println!("eth-relay: run {} stopped; Info handed over", service.start());
            return 0;
        }
        if !pump(upstream, client, &mut info, true) || !pump(client, upstream, &mut info, false) {
            println!("eth-relay: a peer has gone");
            return 1;
        }
        let _ = sys::notify_wait(notify, sys::after_ms(100));
    }
}
