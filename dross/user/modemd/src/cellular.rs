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
    deadline: Option<u64>,
    registration: Option<u8>,
}

impl Monitor {
    /// The router correlates one request per port. Read registration first, then RSSI.
    /// An unavailable RSSI still yields a registration sample.
    pub fn poll(&mut self, ports: &mut impl Ports, now: u64) -> Option<[u8; 14]> {
        if self.deadline.is_none() {
            if now < self.next {
                return None;
            }
            self.next = now.saturating_add(PERIOD);
            // QRTR identifies the modem's NAS client by this address. Keep it between samples.
            let port = match self.port {
                Some(port) => port,
                None => {
                    let port = ports.open(NAS).ok()?;
                    self.port = Some(port);
                    port
                }
            };
            if !self.request(ports, port, SERVING, now) {
                return self.disconnected(ports, port, now);
            }
        }
        let port = self.port?;
        for _ in 0..8 {
            let bytes = match ports.receive(port) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => break,
                Err(_) => return self.disconnected(ports, port, now),
            };
            let expected = if self.registration.is_none() {
                SERVING
            } else {
                SIGNAL
            };
            let Ok(message) = Message::parse(&bytes) else {
                continue;
            };
            if message.kind != Kind::Response
                || message.transaction != self.transaction
                || message.id != expected
            {
                continue;
            }
            if message.field(2).ok().flatten() != Some(&[0, 0, 0, 0]) {
                return self.finish(now, None);
            }
            let value = message.field(1).ok().flatten().unwrap_or_default();
            if expected == SIGNAL {
                let strength = match value {
                    [dbm, radio] if *radio != 0 && (-125..=-20).contains(&(*dbm as i8)) => {
                        Some(*dbm as i8)
                    }
                    _ => None,
                };
                return self.finish(now, strength);
            }
            if value.len() < 5 || value.len() != 5 + usize::from(value[4]) || value[0] > 4 {
                return self.finish(now, None);
            }
            self.registration = Some(value[0]);
            if !self.request(ports, port, SIGNAL, now) {
                return self.disconnected(ports, port, now);
            }
        }
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            return self.finish(now, None);
        }
        None
    }

    fn request(&mut self, ports: &mut impl Ports, port: u32, id: u16, now: u64) -> bool {
        self.transaction = self.transaction.wrapping_add(1).max(1);
        self.deadline = Some(now.saturating_add(TIMEOUT));
        ports
            .send(
                port,
                &Builder::new(Kind::Request, self.transaction, id).finish(),
            )
            .is_ok()
    }

    fn disconnected(&mut self, ports: &mut impl Ports, port: u32, now: u64) -> Option<[u8; 14]> {
        let _ = ports.close(port);
        self.port = None;
        self.finish(now, None)
    }

    fn finish(&mut self, now: u64, strength: Option<i8>) -> Option<[u8; 14]> {
        self.deadline = None;
        let mut out = [0; 14];
        out[..4].copy_from_slice(b"NAS1");
        out[4..12].copy_from_slice(&now.to_le_bytes());
        out[12] = self.registration.take()?;
        out[13] = strength.unwrap_or(0) as u8;
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use qcom_ipc::Result;

    #[derive(Default)]
    struct Port {
        outstanding: Option<(u16, u16)>,
        reply: Option<Vec<u8>>,
        open: bool,
        opens: usize,
    }

    impl Ports for Port {
        fn open(&mut self, service: u32) -> Result<u32> {
            assert_eq!(service, NAS);
            assert!(!self.open);
            self.open = true;
            self.opens += 1;
            Ok(1)
        }
        fn version(&self, _: u32) -> Option<u32> {
            Some(1)
        }
        fn bound(&self, _: u32) -> bool {
            self.open
        }
        fn send(&mut self, _: u32, bytes: &[u8]) -> Result<()> {
            if !self.open {
                return Err(qcom_ipc::Error::Missing);
            }
            let m = Message::parse(bytes).unwrap();
            assert!(
                self.outstanding.replace((m.id, m.transaction)).is_none(),
                "a second request would overwrite the router's correlation state"
            );
            Ok(())
        }
        fn receive(&mut self, _: u32) -> Result<Option<Vec<u8>>> {
            Ok(self.reply.take())
        }
        fn close(&mut self, _: u32) -> Result<()> {
            self.open = false;
            self.outstanding = None;
            Ok(())
        }
    }
    impl Port {
        fn answer(&mut self, id: u16, value: &[u8]) {
            let (request, tx) = self.outstanding.take().unwrap();
            assert_eq!(request, id);
            let mut response = Builder::new(Kind::Response, tx, id);
            response.field(2, &[0; 4]).unwrap();
            response.field(1, value).unwrap();
            self.reply = Some(response.finish());
        }
    }
    #[test]
    fn reads_registration_and_strength_in_order_and_times_out_without_inventing_signal() {
        let mut monitor = Monitor::default();
        let mut ports = Port::default();
        for (i, rssi) in [Some(-74i8), None].into_iter().enumerate() {
            let now = i as u64 * PERIOD;
            assert!(monitor.poll(&mut ports, now).is_none());
            ports.answer(SERVING, &[3, 0, 0, 0, 1, 8]);
            assert!(monitor.poll(&mut ports, now + 1).is_none());
            assert_eq!(ports.outstanding.unwrap().0, SIGNAL);
            if let Some(dbm) = rssi {
                ports.answer(SIGNAL, &[dbm as u8, 8]);
            }
            let report = monitor.poll(&mut ports, now + 1 + TIMEOUT).unwrap();
            assert_eq!(&report[..4], b"NAS1");
            assert_eq!(&report[12..], &[3, rssi.unwrap_or(0) as u8]);
            assert!(ports.open);
        }
        // The unanswered RSSI from the second poll can still arrive on this port.
        ports.answer(SIGNAL, &[(-60i8) as u8, 8]);
        assert!(monitor.poll(&mut ports, 2 * PERIOD).is_none());
        assert_eq!(ports.outstanding.unwrap().0, SERVING);
        ports.answer(SERVING, &[0, 0, 0, 0, 0]);
        assert!(monitor.poll(&mut ports, 2 * PERIOD + 1).is_none());
        ports.answer(SIGNAL, &[0, 0]);
        let report = monitor.poll(&mut ports, 2 * PERIOD + 2).unwrap();
        assert_eq!(&report[12..], &[0, 0]);
    }

    #[test]
    fn reuses_one_nas_client_across_samples_and_recovers_after_a_disconnect() {
        let mut monitor = Monitor::default();
        let mut ports = Port::default();
        for i in 0..25 {
            let now = i * PERIOD;
            assert!(monitor.poll(&mut ports, now).is_none());
            ports.answer(SERVING, &[1, 1, 1, 2, 1, 8]);
            assert!(monitor.poll(&mut ports, now + 1).is_none());
            ports.answer(SIGNAL, &[(-83i8) as u8, 8]);
            assert_eq!(
                &monitor.poll(&mut ports, now + 2).unwrap()[12..],
                &[1, (-83i8) as u8]
            );
            assert!(monitor.poll(&mut ports, now + PERIOD - 1).is_none());
        }
        assert_eq!(ports.opens, 1);
        ports.open = false; // the next send discovers that the link disappeared
        assert!(monitor.poll(&mut ports, 25 * PERIOD).is_none());
        assert!(monitor.poll(&mut ports, 26 * PERIOD).is_none());
        assert_eq!(ports.opens, 2);
        assert_eq!(ports.outstanding.unwrap().0, SERVING);
    }
}
