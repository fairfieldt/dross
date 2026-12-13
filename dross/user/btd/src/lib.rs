//! btd: the Bluetooth owner over a transport driver's HCI link (README.md). The program (`src/main.rs`) holds three
//! channels and the broker connection; what it does with them is here, host-tested: [`UsbLink`] is bluetooth-control's
//! link over usbd's HCI link v1, [`AcpiSwitch`] the supply switch over acpid's `bluetooth` channel, and [`lines`] the
//! log, which says what the controller is and how it came and went, and never an address but its OUI, a name or a key.
#![no_std]
extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use bt_host::hci::{self, PacketType};
use oscar_bluetooth_control::host::{Link, Notice};
use oscar_bluetooth_control::switched::{self, Note, Removable, Switch};
use oscar_hci_link::{self as link, Message};

/// One end of a datagram channel, and the system's random bytes.
pub trait Channel {
    /// False if the message was not queued (the channel is full or failed).
    fn send(&mut self, bytes: &[u8]) -> bool;
    /// The next message into `buf`, if one is there.
    fn recv(&mut self, buf: &mut [u8]) -> Option<usize>;
    /// The channel is gone for good.
    fn failed(&self) -> bool;
    fn random(&mut self, out: &mut [u8]);
    fn pairing_draw(&mut self)->Option<u32>{None}
}

/// bluetooth-control's [`Link`] over usbd's HCI link: packets while a controller is there, its arrivals and departures
/// as [`Removable`] presence.
pub struct UsbLink<C: Channel> {
    channel: C,
    packets: VecDeque<(PacketType, Vec<u8>)>,
    presence: VecDeque<bool>,
    /// The controller there now, as its Info said.
    info: Option<link::Info>,
    /// Messages that were not HCI link v1, or packets with no controller.
    pub bad: u32,
}

impl<C: Channel> UsbLink<C> {
    pub fn new(channel: C) -> Self {
        Self { channel, packets: VecDeque::new(), presence: VecDeque::new(), info: None, bad: 0 }
    }

    /// What the controller there now said it is.
    pub fn info(&self) -> Option<link::Info> {
        self.info
    }

    /// No peer failure or unobserved arrival. Leave transitions for the host's normal poll.
    pub fn absent_for_sleep(&mut self) -> bool {
        self.pump();
        !self.channel.failed() && self.info.is_none() && self.presence.is_empty()
    }

    fn pump(&mut self) {
        let mut buf = [0u8; link::MAX_MESSAGE];
        while let Some(n) = self.channel.recv(&mut buf) {
            match link::decode(&buf[..n.min(buf.len())]) {
                // A new controller session: nothing of an earlier one is kept.
                Ok(Message::Info(info)) => {
                    self.packets.clear();
                    self.info = Some(info);
                    self.presence.push_back(true);
                }
                Ok(Message::Gone) => {
                    self.packets.clear();
                    self.info = None;
                    self.presence.push_back(false);
                }
                Ok(Message::Packet(kind, packet)) if self.info.is_some() => {
                    let kind = match kind {
                        link::Kind::Event => PacketType::Event,
                        link::Kind::Acl => PacketType::Acl,
                        link::Kind::Command => {
                            self.bad += 1;
                            continue;
                        }
                    };
                    self.packets.push_back((kind, packet.to_vec()));
                }
                _ => self.bad += 1,
            }
        }
    }
}

impl<C: Channel> Link for UsbLink<C> {
    fn send(&mut self, kind: PacketType, packet: &[u8]) -> bool {
        let kind = match kind {
            PacketType::Command => link::Kind::Command,
            PacketType::Acl => link::Kind::Acl,
            PacketType::Event => return false,
        };
        if self.info.is_none() {
            return false;
        }
        match link::encode(Message::Packet(kind, packet)) {
            Ok(bytes) => self.channel.send(&bytes),
            Err(_) => false,
        }
    }
    fn recv(&mut self) -> Option<(PacketType, Vec<u8>)> {
        if self.packets.is_empty() {
            self.pump();
        }
        self.packets.pop_front()
    }
    fn pairing_draw(&mut self)->Option<u32>{self.channel.pairing_draw()}
    fn random(&mut self, out: &mut [u8]) {
        self.channel.random(out);
    }
    fn failed(&self) -> bool {
        self.channel.failed()
    }
}

impl<C: Channel> Removable for UsbLink<C> {
    fn presence(&mut self) -> Option<bool> {
        self.pump();
        self.presence.pop_front()
    }
    fn query(&mut self) {
        if let Ok(bytes) = link::encode(Message::Query) {
            self.channel.send(&bytes);
        }
    }
}

/// acpid's `bluetooth` channel (user/acpid/src/wire.rs): `BTQ1` and 4 zero bytes asks, `BTS1` and a u32 switches;
/// `BTV1`, an i32 status (0 done) and the u32 state in force answer.
pub struct AcpiSwitch<C: Channel> {
    channel: C,
}

pub const QUERY: &[u8; 8] = b"BTQ1\0\0\0\0";

pub fn set_request(on: bool) -> [u8; 8] {
    let mut r = *b"BTS1\0\0\0\0";
    r[4] = on as u8;
    r
}

/// An acpid reply: the supply's state, or the refusal's status. None if it is no `BTV1` reply.
pub fn parse_reply(bytes: &[u8]) -> Option<Result<bool, i32>> {
    if bytes.len() != 12 || &bytes[..4] != b"BTV1" {
        return None;
    }
    let status = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let state = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    Some(if status == 0 { Ok(state == 1) } else { Err(status) })
}

impl<C: Channel> AcpiSwitch<C> {
    pub fn new(channel: C) -> Self {
        Self { channel }
    }
}

impl<C: Channel> Switch for AcpiSwitch<C> {
    fn request(&mut self, on: Option<bool>) -> bool {
        match on {
            None => self.channel.send(QUERY),
            Some(on) => self.channel.send(&set_request(on)),
        }
    }
    fn answer(&mut self) -> Option<Result<bool, i32>> {
        let mut buf = [0u8; 64];
        loop {
            let n = self.channel.recv(&mut buf)?;
            if let Some(answer) = parse_reply(&buf[..n.min(buf.len())]) {
                return Some(answer);
            }
        }
    }
}

/// "1.1", "4.2": the specification an HCI or LMP version number stands for (Assigned Numbers §2.1).
pub fn version_name(v: u8) -> &'static str {
    match v {
        0 => "1.0b",
        1 => "1.1",
        2 => "1.2",
        3 => "2.0",
        4 => "2.1",
        5 => "3.0",
        6 => "4.0",
        7 => "4.1",
        8 => "4.2",
        9 => "5.0",
        10 => "5.1",
        11 => "5.2",
        12 => "5.3",
        13 => "5.4",
        _ => "later",
    }
}

fn company(id: u16) -> &'static str {
    match id {
        10 => " (Cambridge Silicon Radio)",
        15 => " (Broadcom)",
        29 => " (Qualcomm)",
        2 => " (Intel)",
        _ => "",
    }
}

/// The OUI of an address held least significant byte first, as the log shows it: the rest is never shown.
pub fn oui(address: [u8; 6]) -> String {
    format!("{:02X}:{:02X}:{:02X}", address[5], address[4], address[3])
}

/// The log's lines for one note. `arrived` is the controller's Info for an arrival, `address` the controller's public
/// address once it has started.
pub fn lines(note: &Note, arrived: Option<link::Info>, address: Option<[u8; 6]>) -> Vec<String> {
    let one = |s: String| alloc::vec![s];
    match note {
        Note::Supply(on) => one(format!("btd: acpid says the module's power is {}", if *on { "on" } else { "off" })),
        Note::SwitchFailed(Some(code)) => one(format!("btd: acpid refused the switch (status {code}); Bluetooth is off")),
        Note::SwitchFailed(None) => one(format!("btd: acpid did not answer within {} ms; Bluetooth is off",
            switched::SWITCH_NS / 1_000_000)),
        Note::Present(true) => one(match arrived {
            Some(i) => format!("btd: controller arrived: {:04x}:{:04x} release {:x}.{:02x}, USB {} speed", i.vendor,
                i.product, i.release >> 8, i.release & 0xff, match i.speed {
                    1 => "low",
                    2 => "full",
                    3 => "high",
                    4 => "super",
                    _ => "unknown",
                }),
            None => String::from("btd: controller arrived"),
        }),
        Note::Present(false) => one(String::from("btd: controller left")),
        Note::NoArrival => one(format!("btd: no controller arrived within {} s of power on; switching it off",
            switched::ARRIVAL_NS / 1_000_000_000)),
        Note::NoStart => one(format!("btd: the controller's start-up did not finish within {} s; switching it off",
            switched::START_NS / 1_000_000_000)),
        Note::DidNotLeave => one(format!("btd: the controller was still there {} s after power off",
            switched::LEAVE_NS / 1_000_000_000)),
        Note::Lost => one(format!("btd: the controller left while on; waiting {} s for it to come back",
            switched::ARRIVAL_NS / 1_000_000_000)),
        Note::Host(Notice::Ready(info)) => {
            let v = info.version;
            let mut out = Vec::new();
            out.push(format!("btd: HCI start-up done: Reset, Read_Local_Version_Information, Read_BD_ADDR, Read_Buffer_Size, {}",
                if info.le { "LE_Read_Buffer_Size, Set_Event_Mask, LE_Set_Event_Mask" } else { "Read_Local_Supported_Features" }));
            out.push(format!("btd: version: HCI {} (revision {:#06x}), LMP {} (subversion {:#06x}), manufacturer {}{}",
                version_name(v.hci_version), v.hci_subversion, version_name(v.lmp_version), v.lmp_subversion,
                v.company_id, company(v.company_id)));
            if let Some(f) = info.features {
                let has = |bit| hci::feature::has(&f, bit);
                let yes = |b: bool| if b { "yes" } else { "no" };
                out.push(format!("btd: features {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}: encryption {}, RSSI \
                    inquiry {}, EIR {}, SSP {}, LE {}", f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7],
                    yes(has(hci::feature::ENCRYPTION)), yes(has(hci::feature::RSSI_WITH_INQUIRY_RESULTS)),
                    yes(has(hci::feature::EXTENDED_INQUIRY_RESPONSE)), yes(has(hci::feature::SECURE_SIMPLE_PAIRING)),
                    yes(has(hci::feature::LE_SUPPORTED))));
            }
            out.push(format!("btd: buffers: ACL {} bytes x {}, SCO {} bytes x {}{}", info.buffer.acl_length,
                info.buffer.acl_packets, info.buffer.sco_length, info.buffer.sco_packets,
                if info.le { format!(", LE ACL {} bytes x {}", info.acl_length, info.acl_packets) } else { String::new() }));
            out.push(match address {
                Some(a) => format!("btd: own address present, OUI {}", oui(a)),
                None => String::from("btd: own address absent"),
            });
            out.push(format!("btd: Bluetooth on ({})", if info.le { "LE and BR/EDR" } else { "BR/EDR only" }));
            out
        }
        Note::Host(Notice::Discovered { le, classic, .. }) => {
            one(format!("btd: discovery done: {} devices answered ({classic} BR/EDR, {le} LE)", le + classic))
        }
        Note::Host(Notice::Failed(f)) => one(format!("btd: failed at {:?}: {:?}", f.step, f.kind)),
        Note::Host(Notice::Input(_)) => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
