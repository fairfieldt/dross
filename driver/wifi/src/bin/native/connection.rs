// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Single-channel legacy MLME. Radio calibration is the caller's prerequisite.
use super::*;
use alloc::string::String;
use credentials::{Credentials, Secret};
use station::{Candidate, Peer, Response};

pub(super) fn credentials(b: &Bootstrap) -> Result<Credentials, String> {
    let capability =
        b.handle(credentials::CAP_NAME).ok_or_else(|| alloc::format!("missing private Wi-Fi credentials"))?;
    let result = (|| {
        let size = sys::mem_size(capability).map_err(|_| alloc::format!("credential object size failed"))?;
        if size == 0 || size > 4096 {
            return Err(alloc::format!("invalid credential object size"));
        }
        let address = sys::vm_map(capability, 0, size, 0, dross_abi::vm::READ)
            .map_err(|_| alloc::format!("credential object map failed"))?;
        let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, size as usize) };
        let parsed = Credentials::parse_padded(bytes).map_err(|_| alloc::format!("invalid private Wi-Fi credentials"));
        let unmapped = sys::vm_unmap(address, size).map_err(|_| alloc::format!("credential object unmap failed"));
        match (parsed, unmapped) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    })();
    let closed = sys::close(capability).map_err(|_| alloc::format!("credential capability close failed"));
    match (result, closed) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) | (_, Err(error)) => Err(error),
    }
}
pub(super) fn select(io: &mut Native, credentials: &Credentials, deadline: u64) -> Result<Candidate, String> {
    let mut selected: Option<Candidate> = None;
    let (mut beacons, mut matching, mut compatible) = (0u32, 0u32, 0u32);
    while io.now_us() < deadline {
        let Some(packet) = io.receive_packet()? else {
            io.delay_us(1000);
            continue;
        };
        let Ok(packet) = packet else {
            continue;
        };
        if packet.firmware {
            continue;
        }
        let Ok(Some(beacon)) = rx::beacon(&packet.bytes) else {
            continue;
        };
        beacons += 1;
        if beacon.ssid == credentials.ssid() && beacon.channel.or(packet.channel) == Some(credentials.channel) {
            matching += 1;
        }
        let Ok(Some(candidate)) = Candidate::from_beacon(
            &beacon,
            packet.channel,
            packet.signal,
            credentials.ssid(),
            credentials.channel,
            credentials.bssid,
        ) else {
            continue;
        };
        compatible += 1;
        if selected.as_ref().is_none_or(|old| candidate.signal > old.signal) {
            selected = Some(candidate);
        }
    }
    println!("deck-wifi: station scan {beacons} beacons, {matching} matching SSID/channel, {compatible} compatible");
    selected.ok_or_else(|| alloc::format!("no compatible WPA2-CCMP access point on configured channel"))
}
pub(super) struct Connection {
    pub peer: Peer,
    pub session: rsn::Session,
    pub received: u64,
    pub sent: u64,
    pub rejected: u64,
    ethernet_received: u64,
    eapol_received: u64,
    drops: DropCounts,
    was_authorized: bool,
    rekey_deadline: Option<u64>,
}
#[derive(Default, Debug)]
struct DropCounts {
    descriptor: u64,
    header: u64,
    peer: u64,
    ccmp_format: u64,
    no_key: u64,
    replay: u64,
    integrity: u64,
    llc: u64,
    plaintext: u64,
    port_closed: u64,
    eapol: u64,
}
impl DropCounts {
    fn add(&mut self, reason: rsn::DropReason) {
        let counter = match reason {
            rsn::DropReason::Header => &mut self.header,
            rsn::DropReason::Peer => &mut self.peer,
            rsn::DropReason::CcmpFormat => &mut self.ccmp_format,
            rsn::DropReason::NoKey => &mut self.no_key,
            rsn::DropReason::Replay => &mut self.replay,
            rsn::DropReason::Integrity => &mut self.integrity,
            rsn::DropReason::Llc => &mut self.llc,
            rsn::DropReason::Plaintext => &mut self.plaintext,
            rsn::DropReason::PortClosed => &mut self.port_closed,
            rsn::DropReason::Eapol => &mut self.eapol,
        };
        *counter += 1;
    }
}
impl Connection {
    pub(super) fn report(&self) {
        println!(
            "deck-wifi: station RX {} Ethernet, {} accepted EAPOL; drops {:?}",
            self.ethernet_received, self.eapol_received, self.drops
        );
    }
    pub(super) fn associate(
        io: &mut Native,
        own: [u8; 6],
        candidate: &Candidate,
        credentials: &Credentials,
    ) -> Result<Self, String> {
        Self::associate_until(io,own,candidate,credentials,u64::MAX)
    }
    pub(super) fn associate_until(
        io:&mut Native,own:[u8;6],candidate:&Candidate,credentials:&Credentials,deadline:u64,
    )->Result<Self,String> {
        let peer = Peer { own, bssid: candidate.bssid };
        let mut session = match credentials.secret() {
            Secret::Passphrase(passphrase) => rsn::Session::with_passphrase(
                own,
                peer.bssid,
                credentials.ssid(),
                passphrase,
                &candidate.rsn_ie,
                &candidate.rsnxe_ie,
            ),
            Secret::Pmk(pmk) => {
                rsn::Session::new(own, peer.bssid, credentials.ssid(), pmk, &candidate.rsn_ie, &candidate.rsnxe_ie)
            }
        }
        .map_err(|e| alloc::format!("RSN session setup: {e:?}"))?;
        station::configure_port(io, peer, None, candidate.interval)
            .map_err(|e| alloc::format!("station port: {e:?}"))?;
        io.setup_transmit()?;
        io.enable_transmit()?;
        let mut frame = [0; 256];
        let length = peer.authentication(&mut frame, 0).map_err(|e| alloc::format!("authentication frame: {e:?}"))?;
        exchange(io, peer, &frame[..length], false,deadline)?;
        println!("deck-wifi: open authentication accepted");
        let length = peer
            .association(&mut frame, 1, credentials.ssid(), &candidate.rates)
            .map_err(|e| alloc::format!("association frame: {e:?}"))?;
        // The caller owns and erases credentials, or retains them privately
        // for the explicit disconnect/rejoin power lifecycle.
        let aid = exchange(io, peer, &frame[..length], true,deadline)?;
        station::configure_port(io, peer, Some(aid), candidate.interval)
            .map_err(|e| alloc::format!("associated port: {e:?}"))?;
        let mailbox_deadline = io.now_us() + 50_000;
        io.mailbox(1, &[1, 0], mailbox_deadline).map_err(|e| alloc::format!("firmware media status: {e:?}"))?;
        io.mailbox(0x2c, &[0, 0], mailbox_deadline).map_err(|e| alloc::format!("firmware default port: {e:?}"))?;
        session.associated(2).map_err(|e| alloc::format!("RSN association event: {e:?}"))?;
        println!("deck-wifi: association accepted, AID {aid}; RSN controlled port closed");
        Ok(Self {
            peer,
            session,
            received: 0,
            sent: 0,
            rejected: 0,
            ethernet_received: 0,
            eapol_received: 0,
            drops: DropCounts::default(),
            was_authorized: false,
            rekey_deadline: None,
        })
    }
    /// One bounded RX/timer iteration; plain data never escapes the RSN port.
    pub(super) fn poll(&mut self, io: &mut Native) -> Result<Option<alloc::vec::Vec<u8>>, String> {
        let mut ethernet = None;
        if let Some(packet) = io.receive_packet()? {
            match packet {
                Ok(packet) if !packet.firmware => {
                    if let Some(reason) = self.peer.disconnect(&packet.bytes) {
                        self.session.close().map_err(|e| alloc::format!("RSN port close: {e:?}"))?;
                        io.pause_transmit();
                        return Err(alloc::format!("access point disconnected station: reason {reason}"));
                    }
                    if packet.bytes.first().is_some_and(|fc| fc & 0x0c == 8) {
                        self.received += 1;
                        if packet.decrypted {
                            return Err(alloc::format!("hardware unexpectedly decrypted a station packet"));
                        }
                        match self.session.receive_data_checked(&packet.bytes) {
                            Ok(Some(frame)) => {
                                self.ethernet_received += 1;
                                ethernet = Some(frame);
                            }
                            Ok(None) => self.eapol_received += 1,
                            Err(error) => {
                                self.rejected += 1;
                                self.drops.add(error.reason);
                            }
                        }
                    }
                }
                Err(_) => {
                    self.rejected += 1;
                    self.drops.descriptor += 1;
                }
                _ => {}
            }
        }
        self.session.poll().map_err(|e| alloc::format!("RSN timer: {e:?}"))?;
        while let Some(event) = self.session.pop() {
            match event {
                rsn::Event::Transmit(frame) => {
                    let deadline = io.now_us() + 100_000;
                    io.submit_frame(&frame, deadline)?;
                    self.sent += 1;
                    println!(
                        "deck-wifi: RSN frame submitted; controlled port {}",
                        if self.session.authorized() { "authorized" } else { "closed" }
                    );
                }
                rsn::Event::Disconnected(reason) => {
                    return Err(alloc::format!("RSN disconnected station: reason {reason}"));
                }
            }
        }
        if self.session.authorized() {
            self.was_authorized = true;
            self.rekey_deadline = None;
        } else if self.was_authorized {
            let deadline = *self.rekey_deadline.get_or_insert_with(|| io.now_us() + 10_000_000);
            if io.now_us() >= deadline {
                self.session.close().map_err(|e| alloc::format!("RSN port close: {e:?}"))?;
                io.pause_transmit();
                return Err(alloc::format!("RSN rekey timed out"));
            }
        }
        Ok(ethernet)
    }
    pub(super) fn handshake(&mut self, io: &mut Native, deadline: u64) -> Result<(), String> {
        while io.now_us() < deadline {
            self.poll(io)?;
            if self.session.authorized() {
                println!(
                    "deck-wifi: WPA2-CCMP controlled port authorized; {} data RX, {} RSN TX, {} rejected",
                    self.received, self.sent, self.rejected
                );
                self.report();
                return Ok(());
            }
            io.delay_us(1000);
        }
        Err(alloc::format!(
            "WPA2 handshake timed out; {} data RX, {} RSN TX, {} rejected",
            self.received,
            self.sent,
            self.rejected
        ))
    }
}
fn exchange(io: &mut Native, peer: Peer, frame: &[u8], association: bool, overall:u64) -> Result<u16, String> {
    for attempt in 0..3 {
        if io.now_us()>=overall{return Err(alloc::format!("station exchange deadline"));}
        let deadline = (io.now_us() + 800_000).min(overall);
        io.submit_frame(frame, deadline)?;
        println!(
            "deck-wifi: {} request submitted, attempt {}",
            if association { "association" } else { "authentication" },
            attempt + 1
        );
        while io.now_us() < deadline {
            let Some(packet) = io.receive_packet()? else {
                io.delay_us(1000);
                continue;
            };
            let Ok(packet) = packet else {
                continue;
            };
            if packet.firmware {
                continue;
            }
            if let Some(reason) = peer.disconnect(&packet.bytes) {
                return Err(alloc::format!("access point rejected station: reason {reason}"));
            }
            match peer.response(&packet.bytes) {
                Ok(Some(Response::Authentication { status })) if !association => {
                    if status != 0 {
                        return Err(alloc::format!("authentication rejected: status {status}"));
                    }
                    return Ok(0);
                }
                Ok(Some(Response::Association { status, aid, .. })) if association => {
                    if status != 0 {
                        return Err(alloc::format!("association rejected: status {status}"));
                    }
                    return Ok(aid);
                }
                _ => {}
            }
        }
    }
    Err(alloc::format!("{} response timed out", if association { "association" } else { "authentication" }))
}
