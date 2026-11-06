//! What a bridge's PCI Express capability says about its link and slot. Reads only: nothing here changes the port.
use core::fmt;

const CAPABILITY_EXPRESS: u32 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port {
    /// 4: root port, 5: switch upstream, 6: switch downstream.
    pub kind: u32,
    pub most_speed: u32,
    pub most_width: u32,
    pub speed: u32,
    pub width: u32,
    /// Data link layer active, if the port can report it.
    pub active: Option<bool>,
    pub training: bool,
    /// Whether anything is in the slot, if the port has one.
    pub present: Option<bool>,
    /// Device control: the largest payload and read request in effect, in bytes.
    pub payload: u32,
    pub read_request: u32,
}

/// `config` reads a dword of the bridge's configuration space. `None` for a function with no PCI Express capability.
pub fn read(mut config: impl FnMut(u16) -> u32) -> Option<Port> {
    if config(4) >> 16 & 0x10 == 0 {
        return None;
    }
    let mut at = (config(0x34) & 0xfc) as u16;
    for _ in 0..48 {
        if at < 0x40 {
            return None;
        }
        let header = config(at);
        if header & 0xff == CAPABILITY_EXPRESS {
            let control = config(at + 0x08);
            let link_capabilities = config(at + 0x0c);
            let link_status = config(at + 0x10) >> 16;
            let slot = header >> 16 & 0x100 != 0;
            let present = slot.then(|| config(at + 0x18) >> 16 & 0x40 != 0);
            return Some(Port {
                kind: header >> 20 & 0xf,
                most_speed: link_capabilities & 0xf,
                most_width: link_capabilities >> 4 & 0x3f,
                speed: link_status & 0xf,
                width: link_status >> 4 & 0x3f,
                active: (link_capabilities & 1 << 20 != 0).then_some(link_status & 1 << 13 != 0),
                training: link_status & 1 << 11 != 0,
                present,
                payload: 128 << (control >> 5 & 7),
                read_request: 128 << (control >> 12 & 7),
            });
        }
        at = (header >> 8 & 0xfc) as u16;
    }
    None
}

impl fmt::Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            4 => "root port",
            5 => "upstream port",
            6 => "downstream port",
            0 | 1 => "endpoint",
            _ => "other port",
        };
        write!(f, "{kind} link gen{} x{} of gen{} x{}", self.speed, self.width, self.most_speed, self.most_width)?;
        match self.active {
            Some(active) => write!(f, ", {}", if active { "active" } else { "inactive" })?,
            None => write!(f, ", activity unreported")?,
        }
        if self.training {
            write!(f, ", training")?;
        }
        match self.present {
            Some(present) => write!(f, ", slot {}", if present { "occupied" } else { "empty" }),
            None => write!(f, ", no slot"),
        }?;
        write!(f, ", payload {}, read request {}", self.payload, self.read_request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn space(words: &[(u16, u32)]) -> impl FnMut(u16) -> u32 + '_ {
        move |at| words.iter().find(|word| word.0 == at).map_or(0, |word| word.1)
    }

    #[test]
    fn reads_a_downstream_port_with_a_slot() {
        let link_capabilities = 1 << 20 | 4 << 4 | 3;
        let link_status = (1u32 << 13 | 1 << 4 | 2) << 16;
        let port = read(space(&[(4, 0x10 << 16), (0x34, 0x40), (0x40, 0x50 << 8 | 1), (0x50, 0x0162 << 16 | 0x10), (0x58, 1 << 5 | 2 << 12), (0x5c, link_capabilities), (0x60, link_status), (0x68, 0x40 << 16)])).unwrap();
        assert_eq!(port, Port { kind: 6, most_speed: 3, most_width: 4, speed: 2, width: 1, active: Some(true), training: false, present: Some(true), payload: 256, read_request: 512 });
        assert_eq!(format!("{port}"), "downstream port link gen2 x1 of gen3 x4, active, slot occupied, payload 256, read request 512");
    }

    #[test]
    fn says_what_a_port_cannot_report() {
        let port = read(space(&[(4, 0x10 << 16), (0x34, 0x40), (0x40, 0x0052 << 16 | 0x10), (0x4c, 1 << 4 | 1)])).unwrap();
        assert_eq!(format!("{port}"), "upstream port link gen0 x0 of gen1 x1, activity unreported, no slot, payload 128, read request 128");
    }

    #[test]
    fn a_loop_or_no_capability_ends() {
        assert_eq!(read(space(&[])), None);
        assert_eq!(read(space(&[(4, 0x10 << 16), (0x34, 0x40), (0x40, 0x40 << 8 | 1)])), None);
    }
}
