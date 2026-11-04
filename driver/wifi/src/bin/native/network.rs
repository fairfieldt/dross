// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! OETH Ethernet capability over the RSN controlled port, with bounded queues.
use super::*;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use oscar_ethernet::{Info, Link, MAX_PACKET, Packet, decode, encode};
#[derive(Default, Debug)]
struct Counters {
    rx_queued_frames: u64,
    rx_queued_bytes: u64,
    rx_delivered_frames: u64,
    rx_delivered_bytes: u64,
    tx_submitted_frames: u64,
    tx_submitted_bytes: u64,
    rx_backpressure_drop: u64,
    blocked_writes: u64,
}

/// Netd learns the MAC while link is down; calibration and WPA2 may outlast its
/// initial Info deadline. No Ethernet frame is accepted before authorization.
pub(super) fn announce(io: &mut Native, channel: Handle, mac: [u8; 6]) -> Result<(), String> {
    let packet = encode(Packet::Info(Info { mac, mtu: 1500, link: Link { up: false, mbps: 0 } }))
        .map_err(|_| alloc::format!("Ethernet info codec failed"))?;
    let deadline = io.now_us() + 2_000_000;
    loop {
        match sys::channel_write(channel, &packet, &[]) {
            Ok(()) => {
                println!("deck-wifi: OETH info MAC {mac:02x?}, MTU1500, link down");
                return Ok(());
            }
            Err(dross_rt::Error::ShouldWait) if io.now_us() < deadline => io.delay_us(1000),
            Err(e) => return Err(alloc::format!("Ethernet initial info: {e:?}")),
        }
    }
}

pub(super) fn serve(
    io: &mut Native,
    connection: &mut connection::Connection,
    channel: Option<Handle>,
) -> Result<(), String> {
    let Some(channel) = channel else {
        // A bounded commissioning check does not require a netd capability.
        let deadline = io.now_us() + 3_000_000;
        while io.now_us() < deadline {
            connection.poll(io)?;
            io.delay_us(1000);
        }
        println!(
            "deck-wifi: station commissioning complete; {} data RX, {} RSN TX, {} rejected",
            connection.received, connection.sent, connection.rejected
        );
        connection.report();
        return Ok(());
    };
    let link = Link { up: true, mbps: 6 };
    let mut received: VecDeque<Vec<u8>> = VecDeque::with_capacity(32);
    let mut sending: VecDeque<Vec<u8>> = VecDeque::with_capacity(32);
    // The first Info was sent while link was down, before radio calibration.
    received.push_back(encode(Packet::Link(link)).map_err(|_| alloc::format!("Ethernet link codec failed"))?);
    println!("deck-wifi: Ethernet capability ready, 1500-byte MTU");
    let mut counters = Counters::default();
    let mut peer_closed = false;
    let result: Result<(), String> = (|| {
        loop {
            while let Some(packet) = received.front() {
                match sys::channel_write(channel, packet, &[]) {
                    Ok(()) => {
                        if packet[6..8] == 2u16.to_le_bytes() {
                            counters.rx_delivered_frames += 1;
                            counters.rx_delivered_bytes += (packet.len() - 8) as u64;
                        }
                        received.pop_front();
                    }
                    Err(dross_rt::Error::ShouldWait) => {
                        counters.blocked_writes += 1;
                        break;
                    }
                    Err(dross_rt::Error::PeerClosed) => {
                        peer_closed = true;
                        return Ok(());
                    }
                    Err(e) => return Err(alloc::format!("Ethernet capability closed: {e:?}")),
                }
            }
            for _ in 0..32 {
                // Always service RSN/rekey and hardware RX; drop excess Ethernet
                // output under backpressure rather than holding a device ring.
                if let Some(frame) = connection.poll(io)? {
                    if received.len() < 32 {
                        received.push_back(
                            encode(Packet::Frame(&frame)).map_err(|_| alloc::format!("Ethernet RX codec failed"))?,
                        );
                        counters.rx_queued_frames += 1;
                        counters.rx_queued_bytes += frame.len() as u64;
                    } else {
                        counters.rx_backpressure_drop += 1;
                    }
                }
            }
            let mut bytes = [0; MAX_PACKET];
            let mut handles = [Handle(0); 64];
            for _ in 0..32 {
                if sending.len() == 32 {
                    break;
                }
                match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                    Ok((length, count)) => {
                        for &handle in &handles[..count] {
                            let _ = sys::close(handle);
                        }
                        if count != 0 {
                            return Err(alloc::format!("Ethernet peer sent handles"));
                        }
                        let Ok(Packet::Frame(frame)) = decode(&bytes[..length]) else {
                            return Err(alloc::format!("invalid Ethernet capability packet"));
                        };
                        sending.push_back(frame.to_vec());
                    }
                    Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => break,
                    Err(dross_rt::Error::PeerClosed) => {
                        peer_closed = true;
                        return Ok(());
                    }
                    Err(e) => return Err(alloc::format!("Ethernet capability closed: {e:?}")),
                }
            }
            // Pairwise rekey can temporarily close the port while the AP sends
            // M3. Keep bounded Ethernet backlog until RSN reauthorizes it.
            if connection.session.authorized() {
                if let Some(ethernet) = sending.pop_front() {
                    let frame = connection
                        .session
                        .ethernet(&ethernet)
                        .map_err(|e| alloc::format!("Ethernet TX rejected: {e:?}"))?;
                    let deadline = io.now_us() + 100_000;
                    io.submit_frame(&frame, deadline)?;
                    counters.tx_submitted_frames += 1;
                    counters.tx_submitted_bytes += ethernet.len() as u64;
                }
            }
            io.delay_us(1000);
        }
    })();
    let closed = connection.session.close().map_err(|e| alloc::format!("RSN port close: {e:?}"));
    io.pause_transmit();
    println!("deck-wifi: OETH stopped, peer_closed={peer_closed}, {counters:?}");
    connection.report();
    // Link-down is best effort on peer loss; no blocking channel operation may
    // delay stopping RF queues or wiping the private RSN session.
    if let Ok(packet) = encode(Packet::Link(Link { up: false, mbps: 0 })) {
        let _ = sys::channel_write(channel, &packet, &[]);
    }
    result.and(closed)
}
