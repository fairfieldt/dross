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
    let mut port = Port::new(channel)?;
    let result: Result<(), String> = (|| {
        while port.step(io, connection)? {
            io.delay_us(1000);
        }
        Ok(())
    })();
    let closed = connection.session.close().map_err(|e| alloc::format!("RSN port close: {e:?}"));
    io.pause_transmit();
    port.report();
    connection.report();
    if let Ok(packet) = encode(Packet::Link(Link { up: false, mbps: 0 })) {
        let _ = sys::channel_write(channel, &packet, &[]);
    }
    result.and(closed)
}

/// CPU-owned OETH queues survive a private device pause. No method called in
/// Paused/Failed touches a register or an RSN timer.
pub(super) struct Port {
    channel: Handle,
    received: VecDeque<Vec<u8>>,
    sending: VecDeque<Vec<u8>>,
    counters: Counters,
    peer_closed: bool,
    link_up_logged: bool,
    arp: deck_wifi::ethernet_diag::Witness,
}
impl Port {
    pub(super) fn new(channel: Handle) -> Result<Self, String> {
        let mut port = Self {
            channel,
            received: VecDeque::with_capacity(32),
            sending: VecDeque::with_capacity(32),
            counters: Counters::default(),
            peer_closed: false,
            link_up_logged: false,
            arp: deck_wifi::ethernet_diag::Witness::default(),
        };
        port.link(true)?;
        println!("deck-wifi: Ethernet capability ready, 1500-byte MTU");
        Ok(port)
    }
    pub(super) fn link(&mut self, up: bool) -> Result<(), String> {
        if !up {
            self.received.clear();
            self.sending.clear();
        }
        self.received.push_back(
            encode(Packet::Link(Link { up, mbps: if up { 6 } else { 0 } }))
                .map_err(|_| alloc::format!("Ethernet link codec failed"))?,
        );
        Ok(())
    }
    fn flush(&mut self) -> Result<bool, String> {
        while let Some(packet) = self.received.front() {
            match sys::channel_write(self.channel, packet, &[]) {
                Ok(()) => {
                    if !self.link_up_logged && matches!(decode(packet), Ok(Packet::Link(Link { up: true, .. }))) {
                        println!("deck-wifi: first OETH LinkUp successfully delivered to netd");
                        self.link_up_logged = true;
                    }
                    if packet[6..8] == 2u16.to_le_bytes() {
                        self.counters.rx_delivered_frames += 1;
                        self.counters.rx_delivered_bytes += (packet.len() - 8) as u64;
                    }
                    self.received.pop_front();
                }
                Err(dross_rt::Error::ShouldWait) => {
                    self.counters.blocked_writes += 1;
                    break;
                }
                Err(dross_rt::Error::PeerClosed) => {
                    self.peer_closed = true;
                    return Ok(false);
                }
                Err(e) => return Err(alloc::format!("Ethernet capability closed: {e:?}")),
            }
        }
        Ok(true)
    }
    fn clients(&mut self, paused: bool) -> Result<bool, String> {
        let mut bytes = [0; MAX_PACKET];
        let mut handles = [Handle(0); 64];
        for _ in 0..32 {
            if !paused && self.sending.len() == 32 {
                break;
            }
            match sys::channel_read(self.channel, &mut bytes, &mut handles, 0) {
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
                    if !paused {
                        self.sending.push_back(frame.to_vec());
                    }
                }
                Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => break,
                Err(dross_rt::Error::PeerClosed) => {
                    self.peer_closed = true;
                    return Ok(false);
                }
                Err(e) => return Err(alloc::format!("Ethernet capability closed: {e:?}")),
            }
        }
        Ok(true)
    }
    pub(super) fn dormant(&mut self) -> Result<bool, String> {
        Ok(self.flush()? && self.clients(true)?)
    }
    pub(super) fn step(&mut self, io: &mut Native, connection: &mut connection::Connection) -> Result<bool, String> {
        if !self.flush()? {
            return Ok(false);
        }
        for _ in 0..32 {
            if let Some(frame) = connection.poll(io)? {
                if let Some(arp) = self.arp.rx(&frame) {
                    println!("deck-wifi: first authorized ARP RX {arp:?}");
                }
                if self.received.len() < 32 {
                    self.received.push_back(
                        encode(Packet::Frame(&frame)).map_err(|_| alloc::format!("Ethernet RX codec failed"))?,
                    );
                    self.counters.rx_queued_frames += 1;
                    self.counters.rx_queued_bytes += frame.len() as u64;
                } else {
                    self.counters.rx_backpressure_drop += 1;
                }
            }
        }
        if !self.clients(false)? {
            return Ok(false);
        }
        if connection.session.authorized() {
            if let Some(ethernet) = self.sending.pop_front() {
                let frame = connection
                    .session
                    .ethernet(&ethernet)
                    .map_err(|e| alloc::format!("Ethernet TX rejected: {e:?}"))?;
                let deadline = io.now_us() + 100_000;
                io.submit_frame(&frame, deadline)?;
                if let Some(arp) = self.arp.tx(&ethernet) {
                    println!("deck-wifi: first ARP TX submitted {arp:?}");
                }
                self.counters.tx_submitted_frames += 1;
                self.counters.tx_submitted_bytes += ethernet.len() as u64;
            }
        }
        Ok(true)
    }
    pub(super) fn report(&self) {
        println!("deck-wifi: OETH stopped, peer_closed={}, {:?}", self.peer_closed, self.counters);
        println!("deck-wifi: authorized ARP counters {:?}", self.arp);
    }
}
