//! The modem's operating mode: DMS (QMI service 2) GET_OPERATING_MODE (0x2D),
//! asked once per location session and printed. Read-only: nothing here sets
//! the mode. A session that hears no satellite may be one the modem runs in
//! low-power or offline mode, where under Android a SIM-less phone is online or
//! in airplane mode.
use alloc::vec::Vec;
use core::fmt;
use wcn3990::qmi::{Builder, Kind, Message};

/// The DMS service on QRTR.
pub const SERVICE: u32 = 2;
const GET_OPERATING_MODE: u16 = 0x2d;
/// How long the answer may take.
pub const LIMIT_NS: u64 = 1_000_000_000;

pub fn request(transaction: u16) -> Vec<u8> {
    Builder::new(Kind::Request, transaction, GET_OPERATING_MODE).finish()
}

/// The answer, as the modem gave it.
#[derive(Debug, PartialEq, Eq)]
pub struct Reading {
    /// Result code TLV (result, error), when present.
    pub result: Option<(u16, u16)>,
    pub mode: Option<u8>,
    /// Offline reason bit mask (TLV 0x10).
    pub offline_reason: Option<u16>,
    /// Hardware-restricted mode (TLV 0x11).
    pub hardware_restricted: Option<u8>,
}

/// The response to request `transaction`; None for anything else on the port.
pub fn parse(datagram: &[u8], transaction: u16) -> Option<Reading> {
    let m = Message::parse(datagram).ok()?;
    if m.kind != Kind::Response || m.id != GET_OPERATING_MODE || m.transaction != transaction {
        return None;
    }
    let field = |id| m.field(id).ok().flatten();
    let u16_at = |v: &[u8], at: usize| v.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    Some(Reading {
        result: field(2).and_then(|v| Some((u16_at(v, 0)?, u16_at(v, 2)?))),
        mode: field(1).and_then(|v| v.first().copied()),
        offline_reason: field(0x10).and_then(|v| u16_at(v, 0)),
        hardware_restricted: field(0x11).and_then(|v| v.first().copied()),
    })
}

/// QMI_DMS_OPERATING_MODE names (libqmi).
fn name(mode: u8) -> &'static str {
    match mode {
        0 => "online",
        1 => "low power",
        2 => "factory test",
        3 => "offline",
        4 => "resetting",
        5 => "shutting down",
        6 => "persistent low power",
        7 => "mode-only low power",
        8 => "network test",
        _ => "unknown",
    }
}

impl fmt::Display for Reading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.mode {
            Some(mode) => write!(f, "{mode} ({})", name(mode))?,
            None => f.write_str("none")?,
        }
        write!(f, " offline-reason={:x?} hw-restricted={:?} result={:x?}", self.offline_reason, self.hardware_restricted, self.result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(transaction: u16, fields: &[(u8, &[u8])]) -> Vec<u8> {
        let mut b = Builder::new(Kind::Response, transaction, GET_OPERATING_MODE);
        for (id, value) in fields {
            b.field(*id, value).unwrap();
        }
        b.finish()
    }

    #[test]
    fn the_request_is_an_empty_get_operating_mode() {
        assert_eq!(request(7), [0, 7, 0, 0x2d, 0, 0, 0]);
    }

    #[test]
    fn a_low_power_answer_reads_with_its_reason() {
        let r = parse(&response(3, &[(2, &[0, 0, 0, 0]), (1, &[1]), (0x10, &[0x02, 0x00]), (0x11, &[0])]), 3).unwrap();
        assert_eq!(r, Reading { result: Some((0, 0)), mode: Some(1), offline_reason: Some(2), hardware_restricted: Some(0) });
        assert_eq!(alloc::format!("{r}"), "1 (low power) offline-reason=Some(2) hw-restricted=Some(0) result=Some((0, 0))");
    }

    #[test]
    fn another_transaction_or_message_is_not_the_answer() {
        assert_eq!(parse(&response(4, &[(1, &[0])]), 3), None);
        assert_eq!(parse(&Builder::new(Kind::Response, 3, 0x20).finish(), 3), None);
        assert_eq!(parse(&request(3), 3), None);
        assert_eq!(parse(&[2, 3], 3), None);
    }

    #[test]
    fn a_refusal_keeps_its_result_and_has_no_mode() {
        let r = parse(&response(1, &[(2, &[1, 0, 0x47, 0])]), 1).unwrap();
        assert_eq!(r.result, Some((1, 0x47)));
        assert_eq!(alloc::format!("{r}"), "none offline-reason=None hw-restricted=None result=Some((1, 47))");
    }
}
