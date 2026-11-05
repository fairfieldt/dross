// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Closed private Wi-Fi power protocol. Pause disconnects; Resume rejoins.
pub const REQUEST_LEN: usize = 16;
pub const REPLY_LEN: usize = 32;
pub const INVALID: i32 = -5; // dross InvalidArgs
pub const BUSY: i32 = -12;

/// Linux rtw_pci_stop masks these sources; rtw_wow_rx_dma_stop requests RX
/// release and polls RXDMA_IDLE. Do not reset/retire any ring here. The caller
/// still powers the MAC off and proves PCI interrupt/BME state afterward.
pub fn stop_dma(io: &mut impl crate::Io, deadline: u64) -> crate::Result<()> {
    if io.now_us() >= deadline {
        return Err(crate::Error::Deadline);
    }
    // Linux rtw_wow_bb_stop inspects MGQ_CPU_EMPTY before TXPAUSE. Let the
    // last leaving frame leave the management FIFO before freezing it.
    crate::poll32(io, 0x0418, 1 << 24, 1 << 24, 100_000, deadline)?;
    io.write8(0x0522, 0xff);
    crate::poll8(io, 0x0522, 0xff, 0xff, 100_000, deadline)?;
    for register in [0x00b0, 0x00b8, 0x10b8] {
        io.write32(register, 0);
        crate::poll32(io, register, u32::MAX, 0, 100_000, deadline)?;
    }
    // Both host TX producers are synchronous and must be fully consumed.
    // Firmware/other queues have never received an RF frame from this owner.
    for (register, count) in [(0x03b0, crate::tx::QUEUE_COUNT), (0x132c, crate::h2c::QUEUE_COUNT)] {
        let end = io.now_us().saturating_add(100_000).min(deadline);
        loop {
            let value = io.read32(register);
            if value == u32::MAX {
                return Err(crate::Error::DeviceGone);
            }
            if value & 0xfff >= count as u32 || value >> 16 & 0xfff >= count as u32 {
                return Err(crate::Error::InvalidConfiguration);
            }
            if value & 0xfff == value >> 16 & 0xfff {
                break;
            }
            if io.now_us() >= end {
                return Err(crate::Error::Timeout {
                    register,
                    mask: 0x0fff0fff,
                    expected: value & 0xfff,
                    actual: value,
                });
            }
            io.delay_us(10);
        }
    }
    io.update32(0x0284, 1 << 18, 1 << 18);
    crate::poll32(io, 0x0284, 1 << 17, 1 << 17, 100_000, deadline)
}
/// The paired Linux rtw_wow_rx_dma_start primitive. Ring/index setup and normal
/// MAC/radio initialization must already be complete; no TX is enabled here.
pub fn resume_rx(io: &mut impl crate::Io, deadline: u64) -> crate::Result<()> {
    if io.now_us() >= deadline {
        return Err(crate::Error::Deadline);
    }
    io.update32(0x0284, 1 << 18, 0);
    crate::poll32(io, 0x0284, 1 << 18, 0, 100_000, deadline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Io as RegisterIo;
    use std::vec::Vec;
    #[derive(Default)]
    struct Fake {
        calls: Vec<Op>,
        fail: bool,
    }
    impl Io for Fake {
        fn pause(&mut self) -> Result<(), i32> {
            self.calls.push(Op::Pause);
            if self.fail { Err(-9) } else { Ok(()) }
        }
        fn resume(&mut self) -> Result<(), i32> {
            self.calls.push(Op::Resume);
            if self.fail { Err(-9) } else { Ok(()) }
        }
    }
    fn req(op: Op, sequence: u64) -> [u8; 16] {
        Request { op, sequence }.encode()
    }
    #[test]
    fn exact_closed_wire_and_replay_do_not_duplicate_hardware() {
        let mut s = Session::default();
        let mut io = Fake::default();
        let pause = req(Op::Pause, 1);
        let a = s.handle(&pause, 0, &mut io);
        assert_eq!(&a[..4], b"WIA1");
        assert_eq!(a[24..], [0; 8]);
        assert_eq!(Reply::decode(&a).unwrap().state, State::Paused);
        assert_eq!(s.handle(&pause, 0, &mut io), a);
        assert_eq!(io.calls, [Op::Pause]);
        assert_eq!(Reply::decode(&s.handle(&req(Op::Resume, 2), 0, &mut io)).unwrap().state, State::Running);
        let resume_calls = io.calls.clone();
        assert_eq!(Reply::decode(&s.handle(&pause, 0, &mut io)).unwrap().status, INVALID);
        assert_eq!(io.calls, resume_calls);
    }
    #[test]
    fn malformed_attached_stale_and_zero_sequences_never_touch_hardware() {
        let mut s = Session::default();
        let mut io = Fake::default();
        let good = req(Op::Pause, 1);
        for n in 0..16 {
            assert_eq!(Reply::decode(&s.handle(&good[..n], 0, &mut io)).unwrap().status, INVALID);
        }
        assert_eq!(Reply::decode(&s.handle(&good, 1, &mut io)).unwrap().status, INVALID);
        let mut bad = good;
        bad[0] = b'T';
        assert_eq!(Reply::decode(&s.handle(&bad, 0, &mut io)).unwrap().status, INVALID);
        bad = good;
        bad[4] = 3;
        assert_eq!(Reply::decode(&s.handle(&bad, 0, &mut io)).unwrap().status, INVALID);
        assert_eq!(Reply::decode(&s.handle(&req(Op::Pause, 0), 0, &mut io)).unwrap().status, INVALID);
        assert!(io.calls.is_empty());
        s.handle(&good, 0, &mut io);
        let calls = io.calls.clone();
        assert_eq!(Reply::decode(&s.handle(&req(Op::Resume, 1), 0, &mut io)).unwrap().status, INVALID);
        assert_eq!(io.calls, calls);
    }
    #[test]
    fn uncertain_transition_or_later_fault_cannot_replay_success() {
        for failing in [Op::Pause, Op::Resume] {
            let mut s = Session::default();
            let mut io = Fake::default();
            if failing == Op::Resume {
                s.handle(&req(Op::Pause, 1), 0, &mut io);
            }
            io.fail = true;
            let request = req(failing, 2);
            let failed = s.handle(&request, 0, &mut io);
            assert_eq!(Reply::decode(&failed).unwrap().state, State::Failed);
            assert_ne!(Reply::decode(&failed).unwrap().status, 0);
            let calls = io.calls.clone();
            s.handle(&req(Op::Pause, 3), 0, &mut io);
            assert_eq!(io.calls, calls);
        }
        let mut s = Session::default();
        let mut io = Fake::default();
        let request = req(Op::Pause, 1);
        let success = s.handle(&request, 0, &mut io);
        s.fail();
        let failed = s.handle(&request, 0, &mut io);
        assert_eq!(Reply::decode(&success).unwrap().status, 0);
        assert_eq!(Reply::decode(&failed).unwrap().state, State::Failed);
        assert_ne!(Reply::decode(&failed).unwrap().status, 0);
    }
    #[test]
    fn healthy_eof_only_detaches_without_a_held_pause_or_reply() {
        let mut s = Session::default();
        assert!(s.peer_closed(false));
        assert_eq!(s.state(), State::Running);
        assert!(!s.peer_closed(true));
        assert_eq!(s.state(), State::Failed);
        let mut s = Session::default();
        let mut io = Fake::default();
        s.handle(&req(Op::Pause, 1), 0, &mut io);
        assert!(!s.peer_closed(false));
        assert_eq!(s.state(), State::Failed);
    }
    #[test]
    fn rx_idle_and_both_tx_queues_are_required_before_stop_succeeds() {
        let mut io = crate::test_io::Mock::default();
        io.write32(0x284, 1 << 17);
        io.write32(0x418, 1 << 24);
        stop_dma(&mut io, 200_000).unwrap();
        assert_eq!(io.read8(0x522), 255);
        assert_ne!(io.read32(0x284) & 1 << 18, 0);
        assert!(!io.writes.iter().any(|&(r, _, _)| r == 0x39c || r == 0x100));
        resume_rx(&mut io, 200_000).unwrap();
        assert_eq!(io.read32(0x284) & 1 << 18, 0);
        assert_eq!(io.read8(0x522), 255);
        for (register, value) in [(0x418, 0), (0x284, 0), (0x3b0, 1), (0x132c, 1)] {
            let mut io = crate::test_io::Mock::default();
            io.write32(0x284, 1 << 17);
            io.write32(0x418, 1 << 24);
            io.write32(register, value);
            assert!(stop_dma(&mut io, 200_000).is_err());
            assert!(io.now_us() <= 200_010);
        }
        let mut io = crate::test_io::Mock::default();
        assert!(stop_dma(&mut io, 0).is_err());
        assert!(io.writes.is_empty());
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Op {
    Pause = 1,
    Resume = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum State {
    Running = 0,
    Paused = 1,
    Failed = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    pub sequence: u64,
}
impl Request {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REQUEST_LEN || &bytes[..4] != b"WIP1" {
            return None;
        }
        let op = match u32::from_le_bytes(bytes[4..8].try_into().ok()?) {
            1 => Op::Pause,
            2 => Op::Resume,
            _ => return None,
        };
        let sequence = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        if sequence == 0 {
            return None;
        }
        Some(Self { op, sequence })
    }
    pub fn encode(self) -> [u8; REQUEST_LEN] {
        let mut b = [0; REQUEST_LEN];
        b[..4].copy_from_slice(b"WIP1");
        b[4..8].copy_from_slice(&(self.op as u32).to_le_bytes());
        b[8..].copy_from_slice(&self.sequence.to_le_bytes());
        b
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub op: u32,
    pub sequence: u64,
    pub status: i32,
    pub state: State,
}
impl Reply {
    pub fn encode(self) -> [u8; REPLY_LEN] {
        let mut b = [0; REPLY_LEN];
        b[..4].copy_from_slice(b"WIA1");
        b[4..8].copy_from_slice(&self.op.to_le_bytes());
        b[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        b[16..20].copy_from_slice(&self.status.to_le_bytes());
        b[20..24].copy_from_slice(&(self.state as u32).to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != REPLY_LEN || &b[..4] != b"WIA1" || b[24..] != [0; 8] {
            return None;
        }
        Some(Self {
            op: u32::from_le_bytes(b[4..8].try_into().ok()?),
            sequence: u64::from_le_bytes(b[8..16].try_into().ok()?),
            status: i32::from_le_bytes(b[16..20].try_into().ok()?),
            state: match u32::from_le_bytes(b[20..24].try_into().ok()?) {
                0 => State::Running,
                1 => State::Paused,
                2 => State::Failed,
                _ => return None,
            },
        })
    }
}
/// A terminal asynchronous failure supersedes a cached/queued success, so it
/// cannot falsely acknowledge Running/Paused after the owner is quarantined.
pub fn quarantine_reply(bytes: &[u8]) -> Option<[u8; REPLY_LEN]> {
    let mut reply = Reply::decode(bytes)?;
    reply.state = State::Failed;
    if reply.status == 0 {
        reply.status = BUSY;
    }
    Some(reply.encode())
}

/// Same-thread callbacks. Any error quarantines this session and forbids later
/// hardware access; no rollback after uncertain device state is attempted.
pub trait Io {
    /// Return only after RSN is closed and MAC/interrupts/DMA/BME are stopped.
    fn pause(&mut self) -> Result<(), i32>;
    /// Reinitialize and complete a new authenticated association. No old keys
    /// or packet numbers are restored. PCI/IOMMU thaw is a caller guarantee.
    fn resume(&mut self) -> Result<(), i32>;
}
pub struct Session {
    state: State,
    last: Option<(Request, [u8; REPLY_LEN])>,
}
impl Default for Session {
    fn default() -> Self {
        Self { state: State::Running, last: None }
    }
}
impl Session {
    pub fn state(&self) -> State {
        self.state
    }
    /// An ephemeral coordinator may exit after a fully delivered Resume. No
    /// held hardware pause exists in Running; detach without changing device
    /// state. Unacknowledged transitions and paused/failed owners quarantine.
    pub fn peer_closed(&mut self, undelivered_reply: bool) -> bool {
        if self.state == State::Running && !undelivered_reply {
            return true;
        }
        self.fail();
        false
    }
    pub fn fail(&mut self) {
        self.state = State::Failed;
        // A later asynchronous transport failure must never replay a stale
        // successful Running acknowledgement. Terminal failure supersedes it.
        if let Some((_, reply)) = self.last.as_mut() {
            if let Some(failed) = quarantine_reply(reply) {
                *reply = failed;
            }
        }
    }
    pub fn handle(&mut self, bytes: &[u8], attachments: usize, io: &mut impl Io) -> [u8; REPLY_LEN] {
        let Some(request) = Request::decode(bytes).filter(|_| attachments == 0) else {
            return self.invalid(bytes);
        };
        if let Some((last, reply)) = &self.last {
            if *last == request {
                return *reply;
            }
            if request.sequence <= last.sequence {
                return self.invalid(bytes);
            }
        }
        let legal = matches!((self.state, request.op), (State::Running, Op::Pause) | (State::Paused, Op::Resume));
        let status = if !legal {
            BUSY
        } else {
            let result = match request.op {
                Op::Pause => io.pause(),
                Op::Resume => io.resume(),
            };
            match result {
                Ok(()) => {
                    self.state = match request.op {
                        Op::Pause => State::Paused,
                        Op::Resume => State::Running,
                    };
                    0
                }
                Err(status) => {
                    self.state = State::Failed;
                    if status == 0 { BUSY } else { status }
                }
            }
        };
        let reply = Reply { op: request.op as u32, sequence: request.sequence, status, state: self.state }.encode();
        self.last = Some((request, reply));
        reply
    }
    fn invalid(&self, b: &[u8]) -> [u8; REPLY_LEN] {
        Reply {
            op: b.get(4..8).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())),
            sequence: b.get(8..16).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap())),
            status: INVALID,
            state: self.state,
        }
        .encode()
    }
}
