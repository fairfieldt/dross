//! Isolated Ethernet endpoint for exercising Netstack3 loopback without DMA.
#![no_std]
#![no_main]
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("loopback bootstrap");
    let ethernet = boot.handle("ethernet").expect("Ethernet endpoint");
    let info = dross_ethernet::encode(dross_ethernet::Packet::Info(dross_ethernet::Info {
        mac: [2, 0, 0, 0, 0, 2],
        mtu: 1500,
        link: dross_ethernet::Link {
            up: true,
            mbps: 1000,
        },
    }))
    .unwrap();
    sys::channel_write(ethernet, &info, &[]).expect("Ethernet handshake");
    let mut bytes = [0; dross_ethernet::MAX_PACKET];
    loop {
        // Loopback IP never reaches this external link; discard outgoing DHCP,
        // discovery and off-link traffic rather than pretending it was received.
        match sys::channel_read(ethernet, &mut bytes, &mut [], u64::MAX) {
            Ok((n, 0))
                if matches!(
                    dross_ethernet::decode(&bytes[..n]),
                    Ok(dross_ethernet::Packet::Frame(_))
                ) => {}
            _ => return 1,
        }
    }
}
