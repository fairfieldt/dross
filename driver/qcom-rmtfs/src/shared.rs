// SPDX-License-Identifier: GPL-2.0-only
//! Fixed RFSA geometry/SCM wire plan. Numeric checks establish no memory ownership.
//! R11 source: drivers/uio/msm_sharedmem and secure_buffer.c, pinned by tools.
pub const PAGE: u64 = 4096;
pub const INTERIOR_BYTES: u64 = 0x200000;
pub const OWNED_BYTES: u64 = INTERIOR_BYTES + 2 * PAGE;
pub const CALL_NS: u64 = 250_000_000;
pub const MAX_FRAMES: usize = 16;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Range,
    State,
    Deadline,
    Rejected,
    Uncertain,
}
pub type Result<T> = core::result::Result<T, Error>;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    bytes: [u8; 256],
    frame: [u64; 8],
    interior: u64,
}
impl Plan {
    /// Pure wire plan for exactly one fresh private NC allocation plus one
    /// disjoint descriptor page. Only the kernel owner can establish freshness,
    /// no-WB backing, actual VMIDs, current MSS epoch and pinned lifetime.
    pub fn new(owned_base: u64, owned_bytes: u64, descriptor: u64) -> Result<Self> {
        let end = owned_base.checked_add(OWNED_BYTES).ok_or(Error::Range)?;
        let desc_end = descriptor.checked_add(PAGE).ok_or(Error::Range)?;
        if owned_base == 0
            || owned_base % PAGE != 0
            || owned_bytes != OWNED_BYTES
            || descriptor == 0
            || descriptor % PAGE != 0
            || end > 1u64 << 32
            || desc_end > 1u64 << 32
            || (owned_base < desc_end && descriptor < end)
        {
            return Err(Error::Range);
        }
        let interior = owned_base + PAGE;
        let mut bytes = [0; 256];
        put32(&mut bytes, 0, 3); // one source HLOS VMID
        put64(&mut bytes, 64, interior);
        put64(&mut bytes, 72, INTERIOR_BYTES);
        for (offset, vmid) in [(128, 3), (152, 15)] {
            put32(&mut bytes, offset, vmid);
            put32(&mut bytes, offset + 4, 6);
            // ctx,ctx_size and C-ABI padding remain zero.
        }
        put64(&mut bytes, 192, 4);
        put64(&mut bytes, 200, descriptor + 128);
        put64(&mut bytes, 208, 48);
        put64(&mut bytes, 216, 0);
        Ok(Self {
            bytes,
            interior,
            frame: [
                0x42000c16,
                0x1117,
                descriptor + 64,
                16,
                descriptor,
                descriptor + 192,
                0,
                0,
            ],
        })
    }
    pub fn bytes(&self) -> &[u8; 256] {
        &self.bytes
    }
    pub fn frame(&self) -> [u64; 8] {
        self.frame
    }
    pub fn interior(&self) -> u64 {
        self.interior
    }
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes())
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes())
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Pending,
    InFlight,
    Shared,
    Failed,
}
/// One fixed assignment, no retries after rejection/unknown status. Interrupted
/// frames only resume their original operation with returned A6, at most16 total.
/// Software deadlines do not bound a stuck SMC; an actual WDT guard is required.
pub struct Call {
    plan: Plan,
    frame: [u64; 8],
    deadline: u64,
    state: State,
    issued: usize,
    definitive: bool,
    last: Option<[u64; 8]>,
}
impl Call {
    pub fn new(plan: Plan, now: u64, guard_deadline: u64) -> Result<Self> {
        if now >= guard_deadline {
            return Err(Error::Deadline);
        }
        Ok(Self {
            frame: plan.frame(),
            plan,
            deadline: now.saturating_add(CALL_NS).min(guard_deadline),
            state: State::Pending,
            issued: 0,
            definitive: false,
            last: None,
        })
    }
    pub fn next(&mut self, now: u64) -> Result<Option<[u64; 8]>> {
        if self.state == State::Shared {
            return Ok(None);
        }
        if self.state != State::Pending {
            return Err(Error::State);
        }
        if now >= self.deadline {
            self.state = State::Failed;
            return Err(Error::Deadline);
        }
        if self.issued == MAX_FRAMES {
            self.state = State::Failed;
            return Err(Error::Uncertain);
        }
        self.issued += 1;
        self.state = State::InFlight;
        Ok(Some(self.frame))
    }
    pub fn returned(&mut self, frame: [u64; 8], now: u64) -> Result<()> {
        if self.state != State::InFlight {
            return Err(Error::State);
        }
        self.last = Some(frame);
        if frame[0] == 1 {
            self.frame = self.plan.frame();
            self.frame[0] = 1;
            self.frame[6] = frame[6];
            self.state = State::Pending;
            if now >= self.deadline {
                self.state = State::Failed;
                return Err(Error::Deadline);
            }
            return Ok(());
        }
        self.state = State::Failed;
        self.definitive = frame[0] == 0 || matches!(frame[0] as i64, -5..=-1 | -12);
        if now >= self.deadline {
            return Err(Error::Deadline);
        }
        if frame[0] == 0 && frame[1] == 0 {
            self.state = State::Shared;
            Ok(())
        } else if self.definitive {
            Err(Error::Rejected)
        } else {
            Err(Error::Uncertain)
        }
    }
    pub fn frames(&self) -> usize {
        self.issued
    }
    pub fn last_response(&self) -> Option<[u64; 8]> {
        self.last
    }
    pub fn shared(&self) -> bool {
        self.state == State::Shared
    }
    pub fn issued(&self) -> bool {
        self.issued != 0
    }
    pub fn lane_releasable(&self) -> bool {
        !self.issued() || self.definitive
    }
}
