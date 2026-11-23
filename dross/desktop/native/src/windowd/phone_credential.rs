//! Nonblocking exchange with settingsd on the session-private window channel.
//! A reply is meaningful only for the active request in this run.
use dross_rt::{Handle, sys};
use oscar_desktop::server::Server;

#[derive(Default)]
pub(super) struct Credential {
    pending: Option<(u64, u8, u64)>,
    next_query: u64,
}
impl Credential {
    fn finish(&mut self, server: &mut Server, op: u8, status: u8) {
        match op {
            b'E' => server.finish_enrollment(status == b'Y'),
            b'V' => server.finish_passcode(status == b'Y'),
            _ => (),
        }
        if status == b'?' || op == b'E' && status != b'Y' {
            server.set_lock_credential(None);
            self.next_query = sys::after_ms(1500);
        } else if op == b'?' {
            server.set_lock_credential(match status {
                b'N' => Some(false),
                b'L' => Some(true),
                _ => None,
            });
            self.next_query = sys::after_ms(30_000);
        }
    }
    pub(super) fn reply(&mut self, server: &mut Server, bytes: &[u8]) -> bool {
        if !bytes.starts_with(b"PINR") {
            return false;
        }
        if bytes.len() == 13
            && let Some((id, op, _)) = self.pending
            && bytes[4..12] == id.to_le_bytes()
        {
            self.pending = None;
            self.finish(server, op, bytes[12]);
        }
        true
    }
    pub(super) fn poll(&mut self, server: &mut Server, channel: Option<Handle>) {
        let now = sys::clock();
        if let Some((_, op, deadline)) = self.pending {
            if now >= deadline {
                self.pending = None;
                self.finish(server, op, b'?');
            }
            return;
        }
        let (op, mut digits) = if let Some(pin) = server.take_passcode_enrollment() {
            (b'E', Some(pin))
        } else if let Some(pin) = server.take_passcode_attempt() {
            (b'V', Some(pin))
        } else if now >= self.next_query {
            (b'?', None)
        } else {
            return;
        };
        let mut buf = [0; 19];
        buf[..4].copy_from_slice(b"PINQ");
        buf[4..12].copy_from_slice(&now.to_le_bytes());
        buf[12] = op;
        let len = if let Some(pin) = digits.as_mut() {
            buf[13..].copy_from_slice(pin);
            pin.fill(0);
            19
        } else {
            13
        };
        let sent = channel.is_some_and(|c| sys::channel_write(c, &buf[..len], &[]).is_ok());
        buf[13..].fill(0);
        if sent {
            self.pending = Some((now, op, sys::after_ms(12_000)));
        } else {
            self.finish(server, op, b'?');
        }
    }
}
