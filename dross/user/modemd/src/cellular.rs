//! Read-only NAS queries (libqmi data/qmi-service-nas.json). The status channel carries
//! only registration and RSSI. It has no command for selecting or joining a network.
use qcom_ipc::client::Ports;
use wcn3990::qmi::{Builder, Kind, Message};

const NAS: u32 = 3;
const SERVING: u16 = 0x24;
const SIGNAL: u16 = 0x20;
const PERIOD: u64 = 10_000_000_000;
const TIMEOUT: u64 = 2_000_000_000;

#[derive(Default)]
pub struct Monitor {
    port: Option<u32>,
    transaction: u16,
    next: u64,
    deadline: u64,
    registration: Option<u8>,
    strength: Option<i8>,
}

impl Monitor {
    /// Start two reads every ten seconds. Publish as soon as both answers arrive, or once
    /// the deadline elapses. The next poll uses a fresh port even after a service restart.
    pub fn poll(&mut self, ports: &mut impl Ports, now: u64) -> Option<[u8; 14]> {
        if self.port.is_none() && now >= self.next {
            self.next = now.saturating_add(PERIOD);
            let port = ports.open(NAS).ok()?;
            self.transaction = self.transaction.wrapping_add(2).max(1);
            self.registration = None;
            self.strength = None;
            self.port = Some(port);
            self.deadline = now.saturating_add(TIMEOUT);
            for (id, tx) in [
                (SERVING, self.transaction),
                (SIGNAL, self.transaction.wrapping_add(1)),
            ] {
                let request = Builder::new(Kind::Request, tx, id).finish();
                let _ = ports.send(port, &request);
            }
        }
        let port = self.port?;
        for _ in 0..8 {
            let Ok(Some(bytes)) = ports.receive(port) else {
                break;
            };
            self.answer(&bytes);
        }
        if now < self.deadline && (self.registration.is_none() || self.strength.is_none()) {
            return None;
        }
        let _ = ports.close(port);
        self.port = None;
        let mut out = [0; 14];
        out[..4].copy_from_slice(b"NAS1");
        out[4..12].copy_from_slice(&now.to_le_bytes());
        out[12] = self.registration?;
        out[13] = self.strength.unwrap_or(0) as u8;
        Some(out)
    }

    fn answer(&mut self, bytes: &[u8]) {
        let Ok(message) = Message::parse(bytes) else {
            return;
        };
        if message.kind != Kind::Response || message.field(2).ok().flatten() != Some(&[0, 0, 0, 0])
        {
            return;
        }
        let Ok(Some(value)) = message.field(1) else {
            return;
        };
        match message.id {
            SERVING if message.transaction == self.transaction && value.len() >= 5 => {
                if value.len() == 5 + usize::from(value[4]) && value[0] <= 4 {
                    self.registration = Some(value[0]);
                }
            }
            SIGNAL
                if message.transaction == self.transaction.wrapping_add(1) && value.len() == 2 =>
            {
                let dbm = value[0] as i8;
                if (-125..=-20).contains(&dbm) && value[1] != 0 {
                    self.strength = Some(dbm);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reply(id: u16, tx: u16, data: &[u8]) -> alloc::vec::Vec<u8> {
        let mut answer = Builder::new(Kind::Response, tx, id);
        answer.field(2, &[0; 4]).unwrap();
        answer.field(1, data).unwrap();
        answer.finish()
    }
    #[test]
    fn registration_and_rssi_are_independent_and_bound_to_the_request() {
        let mut m = Monitor {
            transaction: 13,
            ..Monitor::default()
        };
        m.answer(&reply(SERVING, 11, &[1, 0, 0, 0, 1, 8]));
        m.answer(&reply(SERVING, 13, &[1]));
        assert_eq!(m.registration, None);
        m.answer(&reply(SERVING, 13, &[3, 0, 0, 0, 1, 8]));
        m.answer(&reply(SIGNAL, 14, &[(-74i8) as u8, 8]));
        assert_eq!((m.registration, m.strength), (Some(3), Some(-74)));
    }
}
