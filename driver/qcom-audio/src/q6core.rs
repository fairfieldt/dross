// SPDX-License-Identifier: GPL-2.0-only
//! One read-only Q6CORE GET_STATE query. Pure wire/deadline state, no transport
//! or boot authority. Native use still requires the actual ADSP/LPASS/APR owner.
//! Matching R11 q6core.c uses a 100 ms response bound and returns the first raw
//! payload u32.
use crate::{
    Error, Result,
    apr::{self, Header},
};
pub const GET_STATE: u32 = 0x0001290c;
pub const STATE_RESPONSE: u32 = 0x0001290d;
pub const TIMEOUT_US: u64 = 100_000;
const CORE: u8 = 3;
const POLLS: u32 = 65_536;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Prepared,
    Pending,
    Observed(u32),
    Uncertain,
}
pub struct Query {
    token: u32,
    deadline: u64,
    last_now: u64,
    polls: u32,
    phase: Phase,
}
impl Query {
    pub fn new(token: u32, now_us: u64) -> Result<Self> {
        if token == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            token,
            deadline: now_us.checked_add(TIMEOUT_US).ok_or(Error::Invalid)?,
            last_now: now_us,
            polls: 0,
            phase: Phase::Prepared,
        })
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    fn fail<T>(&mut self, error: Error) -> Result<T> {
        self.phase = Phase::Uncertain;
        Err(error)
    }
    pub fn check_time(&mut self, now_us: u64) -> Result<()> {
        if self.phase == Phase::Uncertain {
            return Err(Error::Poisoned);
        }
        if now_us < self.last_now || now_us >= self.deadline {
            return self.fail(Error::Timeout);
        }
        self.last_now = now_us;
        Ok(())
    }
    /// A packet can be taken once. It contains no physical address, gain,
    /// route, AFE configuration or playback operation.
    pub fn take_request(&mut self, now_us: u64) -> Result<[u8; apr::HEADER]> {
        self.check_time(now_us)?;
        if self.phase != Phase::Prepared {
            return Err(Error::Busy);
        }
        let mut packet = [0; apr::HEADER];
        Header::encode_service_command::<CORE>(GET_STATE, self.token, apr::HEADER, &mut packet)?;
        self.phase = Phase::Pending;
        Ok(packet)
    }
    /// Bounded no-packet observation, so a stopped clock cannot permit an
    /// unbounded poll loop. A transport must retain owners on every error.
    pub fn no_reply(&mut self, now_us: u64) -> Result<()> {
        self.check_time(now_us)?;
        if self.phase != Phase::Pending {
            return Err(Error::Invalid);
        }
        if self.polls >= POLLS {
            return self.fail(Error::Timeout);
        }
        self.polls += 1;
        Ok(())
    }
    /// Return the observed raw AVCS state. Zero, unknown or nonzero values are
    /// never converted into an audio-readiness claim by this wire codec.
    /// BASIC_RESULT(status0), ACCEPTED and other events cannot substitute for
    /// the state response, which may come as a response or an event.
    pub fn response(&mut self, now_us: u64, packet: &[u8]) -> Result<Option<u32>> {
        self.no_reply(now_us)?;
        let h = match Header::parse(packet) {
            Ok(h) => h,
            Err(e) => return self.fail(e),
        };
        if h.source_service != CORE
            || h.destination_service != CORE
            || h.source_domain != 4
            || h.destination_domain != 5
            || h.source_port != 0
            || h.destination_port != 0
        {
            return self.fail(Error::Malformed);
        }
        if h.opcode == 0x130d7 {
            return self.fail(Error::Poisoned);
        }
        let payload = h.payload(packet);
        // R11 aprv2_core_fn_q and Linux q6core_callback act on the opcode
        // alone; the ADSP sends this response as message type 0 (event),
        // results/oneplus-6/port-20261111/adsp-apr-2. The token must match.
        if h.opcode == STATE_RESPONSE {
            // R11 q6core.c refuses only payload_size < 4 and reads payload[0];
            // Linux q6core.c reads the first payload word too.
            if h.message_type > 1 || h.token != self.token || payload.len() < 4 {
                return self.fail(Error::Malformed);
            }
            let raw = apr::u32_at(payload, 0);
            self.phase = Phase::Observed(raw);
            return Ok(Some(raw));
        }
        if h.message_type == 0 {
            return Ok(None);
        }
        if h.message_type != 1 || h.token != self.token {
            return self.fail(Error::Malformed);
        }
        if h.opcode == 0x100be {
            return Ok(None);
        }
        if h.opcode == apr::BASIC_RESULT {
            if payload.len() != 8 || apr::u32_at(payload, 0) != GET_STATE {
                return self.fail(Error::Malformed);
            }
            let status = apr::u32_at(payload, 4);
            if status != 0 {
                return self.fail(Error::Dsp(status));
            }
            return Ok(None);
        }
        self.fail(Error::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(opcode: u32, payload: &[u8]) -> std::vec::Vec<u8> {
        let mut b = std::vec![0; apr::HEADER + payload.len()];
        let n = b.len();
        Header::encode_service_command::<CORE>(opcode, 7, n, &mut b).unwrap();
        b[1] = 1;
        b[5] = 4;
        b[9] = 5;
        b[apr::HEADER..].copy_from_slice(payload);
        b
    }
    fn query() -> Query {
        let mut q = Query::new(7, 0).unwrap();
        q.take_request(0).unwrap();
        q
    }
    #[test]
    fn actual_state_is_required_and_raw_values_preserved() {
        for state in [0u32, 1, 0xdeadbeef] {
            let mut q = query();
            let mut ack = [0; 8];
            ack[..4].copy_from_slice(&GET_STATE.to_le_bytes());
            assert_eq!(q.response(1, &packet(apr::BASIC_RESULT, &ack)), Ok(None));
            assert_eq!(q.phase(), Phase::Pending);
            assert_eq!(q.response(2, &packet(0x100be, &[])), Ok(None));
            let mut other = packet(0x1290e, &state.to_le_bytes());
            other[1] = 0;
            assert_eq!(q.response(3, &other), Ok(None), "an unrelated event is not the state");
            assert_eq!(q.response(4, &packet(STATE_RESPONSE, &state.to_le_bytes())), Ok(Some(state)));
            assert_eq!(q.phase(), Phase::Observed(state));
            assert_eq!(q.take_request(5), Err(Error::Busy));
        }
    }
    /// The ADSP's reply in adsp-apr-2, as read from the console: APR version 1,
    /// 8-word header (12 optional bytes), message type 0, token 1, state 1.
    pub(crate) const PHONE_REPLY: [u8; 36] = [
        0x81, 0x00, 0x24, 0x00, 0x03, 0x04, 0x00, 0x00, 0x03, 0x05, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x0d, 0x29,
        0x01, 0x00, 0x02, 0x01, 0x00, 0x04, 0x0b, 0x9c, 0x9f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    ];
    #[test]
    fn phone_reply_with_version1_8_word_header_and_event_type_gives_state_1() {
        let h = Header::parse(&PHONE_REPLY).unwrap();
        assert_eq!((h.version, h.header_bytes, h.message_type, h.token, h.opcode), (1, 32, 0, 1, STATE_RESPONSE));
        assert_eq!(h.payload(&PHONE_REPLY), &[1, 0, 0, 0]);
        let mut q = Query::new(1, 0).unwrap();
        q.take_request(0).unwrap();
        assert_eq!(q.response(1, &PHONE_REPLY), Ok(Some(1)));
        assert_eq!(q.phase(), Phase::Observed(1));
        // Every other check still holds on this packet.
        for (at, value) in [(12, 2), (4, 4), (5, 5), (9, 4), (6, 1), (10, 1), (1, 2), (1, 3)] {
            let mut b = PHONE_REPLY;
            b[at] = value;
            let mut q = Query::new(1, 0).unwrap();
            q.take_request(0).unwrap();
            assert!(q.response(1, &b).is_err(), "byte {at} = {value}");
            assert_eq!(q.phase(), Phase::Uncertain);
        }
        // A header that leaves no state word is refused.
        let mut b = PHONE_REPLY;
        b[0] = 0x91;
        let mut q = Query::new(1, 0).unwrap();
        q.take_request(0).unwrap();
        assert_eq!(q.response(1, &b), Err(Error::Malformed));
    }
    #[test]
    fn longer_state_payload_reads_the_first_word_and_short_one_fails() {
        let mut long = 2u32.to_le_bytes().to_vec();
        long.extend_from_slice(&[0xee; 8]);
        let mut q = query();
        assert_eq!(q.response(1, &packet(STATE_RESPONSE, &long)), Ok(Some(2)));
        let mut q = query();
        assert_eq!(q.response(1, &packet(STATE_RESPONSE, &[1, 0])), Err(Error::Malformed));
        assert_eq!(q.phase(), Phase::Uncertain);
    }
    #[test]
    fn unsupported_is_not_readiness() {
        let mut b = [0; 8];
        b[..4].copy_from_slice(&GET_STATE.to_le_bytes());
        b[4..].copy_from_slice(&3u32.to_le_bytes());
        let mut q = query();
        assert_eq!(q.response(1, &packet(apr::BASIC_RESULT, &b)), Err(Error::Dsp(3)));
        assert_eq!(q.phase(), Phase::Uncertain);
    }
    #[test]
    fn stale_wrong_domain_length_and_reset_are_sticky() {
        let good = packet(STATE_RESPONSE, &1u32.to_le_bytes());
        for (at, value) in [(12, 8), (5, 5), (4, 4), (2, 23), (8, 4)] {
            let mut b = good.clone();
            b[at] = value;
            let mut q = query();
            assert!(q.response(1, &b).is_err());
            assert_eq!(q.phase(), Phase::Uncertain);
            assert_eq!(q.check_time(2), Err(Error::Poisoned));
        }
        let mut q = query();
        assert_eq!(q.response(1, &packet(0x130d7, &[])), Err(Error::Poisoned));
    }
    #[test]
    fn deadlines_reverse_time_and_stopped_clock_are_bounded() {
        let mut q = query();
        assert_eq!(q.check_time(TIMEOUT_US), Err(Error::Timeout));
        let mut q = query();
        q.check_time(2).unwrap();
        assert_eq!(q.check_time(1), Err(Error::Timeout));
        let mut q = query();
        for _ in 0..POLLS {
            q.no_reply(0).unwrap();
        }
        assert_eq!(q.no_reply(0), Err(Error::Timeout));
        assert!(Query::new(0, 0).is_err());
        assert!(Query::new(1, u64::MAX).is_err());
    }
}
