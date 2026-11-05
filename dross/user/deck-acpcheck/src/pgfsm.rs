//! One experimental PGFSM_STATUS load after fixed cold PCI/parent guards.
//! Not a power owner, clock guarantee, engine probe or ready authority.
use super::{BAR_BYTES, BDF, INFO_LEN, Info, READS, RPC_NS, Session, Snapshot, Transport};
use dross_rt::pci::{Request as PciRequest, op};

// The actual provider codec and read-only policy, not a mirrored decoder. This
// runtime-free source inclusion avoids enabling pcid's runtime in host tests or
// changing its existing Cargo defaults. Both packages are frozen together.
#[path = "../../pcid/src/acp_parent.rs"]
pub mod parent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Source(super::Error),
    Guard,
    Parent,
    Mapping,
    Status,
    Stopped,
}
impl From<super::Error> for Error {
    fn from(e: super::Error) -> Self {
        Self::Source(e)
    }
}
pub type Result<T> = core::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub address: u64,
    pub size: u64,
    pub read_only: bool,
}
pub trait Io: Transport {
    /// Only the most recent checked MAP_BAR0 reply's retained memory object.
    /// Native verifies exact size, maps offset0/length40000/VM_READ and retains it.
    fn map_retained_bar0_read_only(&mut self) -> super::Result<Mapping>;
    /// Native has no offset argument and performs one literal base+1428 load.
    fn pgfsm_status_once(&mut self, mapping: Mapping, deadline_ns: u64) -> super::Result<u32>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Inventory,
    Guard1,
    Parent1,
    IntxWrite,
    Guard2,
    Parent2,
    MseWrite,
    Guard3,
    Parent3,
    Map,
    Load,
    Guard4,
    Parent4,
    Complete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub raw: u32,
    pub before_ns: u64,
    pub after_ns: u64,
}
pub struct Probe<T> {
    inner: Session<T>,
    nonce: u64,
    started: bool,
    baseline: Option<Snapshot>,
    pub stage: Stage,
    pub writes_attempted: u8,
    pub load_attempted: bool,
    pub reading: Option<Reading>,
    pub parents: [Option<parent::Reply>; 4],
    pub mapping: Option<Mapping>,
    pub complete: bool,
    pub last_reply_prefix: [u8; 32],
    pub last_reply_bytes: usize,
    pub last_reply_handles: usize,
}
impl<T: Io> Probe<T> {
    pub fn io(&self) -> &T {
        &self.inner.io
    }
    pub fn new(io: T, nonce: u64) -> Result<Self> {
        if nonce == 0 {
            return Err(Error::Source(super::Error::Protocol));
        }
        Ok(Self {
            inner: Session::new(io)?,
            nonce,
            started: false,
            baseline: None,
            stage: Stage::Inventory,
            writes_attempted: 0,
            load_attempted: false,
            reading: None,
            parents: [None; 4],
            mapping: None,
            complete: false,
            last_reply_prefix: [0; 32],
            last_reply_bytes: 0,
            last_reply_handles: 0,
        })
    }
    fn exchange(&mut self, bytes: &[u8; 32], handles: usize) -> Result<super::Reply> {
        if !request_allowed(bytes) {
            return Err(Error::Source(super::Error::Forbidden));
        }
        let now = self.inner.time()?;
        let until = self.inner.deadline.min(now.saturating_add(RPC_NS));
        let reply = self.inner.io.exchange(bytes, until)?;
        self.last_reply_prefix = [0; 32];
        let n = reply.bytes.len().min(32);
        self.last_reply_prefix[..n].copy_from_slice(&reply.bytes[..n]);
        self.last_reply_bytes = reply.bytes.len();
        self.last_reply_handles = reply.handles;
        if self.inner.time()? >= until {
            return Err(Error::Source(super::Error::Timeout));
        }
        if reply.handles != handles {
            return Err(Error::Source(super::Error::Protocol));
        }
        Ok(reply)
    }
    fn pci(&mut self, r: PciRequest, handles: usize) -> Result<(u64, super::Reply)> {
        let reply = self.exchange(&r.encode(), handles)?;
        if !(16..=super::MAX_REPLY).contains(&reply.bytes.len()) {
            return Err(Error::Source(super::Error::Protocol));
        }
        let status = i64::from_le_bytes(reply.bytes[..8].try_into().unwrap());
        if status != 0 {
            return Err(Error::Source(super::Error::Server(status)));
        }
        let value = u64::from_le_bytes(reply.bytes[8..16].try_into().unwrap());
        Ok((value, reply))
    }
    fn inventory(&mut self) -> Result<Info> {
        let (count, reply) = self.pci(
            PciRequest {
                op: op::LIST,
                ..Default::default()
            },
            0,
        )?;
        let payload = &reply.bytes[16..];
        if !payload.len().is_multiple_of(INFO_LEN) || count != (payload.len() / INFO_LEN) as u64 {
            return Err(Error::Source(super::Error::Protocol));
        }
        let mut found = None;
        let mut original = [0; INFO_LEN];
        for bytes in payload.as_chunks::<INFO_LEN>().0 {
            if bytes[6..8] != [0, 0] {
                return Err(Error::Source(super::Error::Protocol));
            }
            let info = Info::decode(bytes).ok_or(Error::Source(super::Error::Protocol))?;
            if info.bdf == BDF {
                if found.replace(info).is_some() {
                    return Err(Error::Source(super::Error::Identity));
                }
                original.copy_from_slice(bytes);
            }
        }
        let info = found.ok_or(Error::Source(super::Error::Identity))?;
        super::validate_inventory(&info)?;
        let (value, opened) = self.pci(
            PciRequest {
                op: op::OPEN,
                bdf: BDF as u32,
                ..Default::default()
            },
            0,
        )?;
        if value != 0 || opened.bytes.len() != 16 + INFO_LEN || opened.bytes[16..] != original {
            return Err(Error::Source(super::Error::Changed));
        }
        Ok(info)
    }
    fn guard(&mut self, info: &Info, command: u16, number: u8) -> Result<()> {
        let s = self.inner.snapshot(info, number)?;
        let f = s.facts();
        if f.command != command
            || f.pci_status != 0x10
            || f.pmcsr != 8
            || f.msi_control != 0x80
            || f.interrupt_line_pin != 0x02ff
            || (f.pcie_device_control_status >> 16) & 0x2f != 0
            || f.pcie_link_control_status & (1 << 27) != 0
        {
            return Err(Error::Guard);
        }
        if let Some(first) = self.baseline {
            for &(at, _) in &READS {
                if super::immutable(at) && s.value(at) != first.value(at) {
                    return Err(Error::Guard);
                }
            }
        } else {
            self.baseline = Some(s);
        }
        Ok(())
    }
    fn parent(&mut self, phase: u32, info: &Info) -> Result<()> {
        let r = parent::Request {
            phase,
            nonce: self.nonce,
            sequence: phase as u64,
        };
        let before = self.inner.time()?;
        let reply = self.exchange(&r.encode(), 0)?;
        let after = self.inner.time()?;
        let p = parent::Reply::decode(&reply.bytes, reply.handles).ok_or(Error::Parent)?;
        let baseline = self.parents[0];
        // Decoded negative facts are retained for diagnostics, never accepted.
        self.parents[(phase - 1) as usize] = Some(p);
        if !p.accepts(r)
            || p.bar_start != info.bars[0].phys
            || p.bar_size != BAR_BYTES
            || p.bar_flags != 0
        {
            return Err(Error::Parent);
        }
        if p.start_ns < before || p.end_ns > after {
            return Err(Error::Parent);
        }
        if let Some(first) = baseline
            && (first.first != p.first
                || first.bridge_count != p.bridge_count
                || first.first_bus != p.first_bus
                || first.last_bus != p.last_bus
                || p.start_ns < first.end_ns)
        {
            return Err(Error::Parent);
        }
        Ok(())
    }
    fn write(&mut self, value: u64) -> Result<()> {
        let expected = match self.writes_attempted {
            0 => 0x400,
            1 => 0x402,
            _ => return Err(Error::Stopped),
        };
        if value != expected {
            return Err(Error::Stopped);
        }
        self.inner.time()?;
        // An uncertain send/reply still consumes this literal store attempt.
        self.writes_attempted += 1;
        let (v, r) = self.pci(
            PciRequest {
                op: op::CONFIG_WRITE,
                bdf: BDF as u32,
                a: 4,
                b: 2,
                c: value,
            },
            0,
        )?;
        if v != 0 || r.bytes.len() != 16 {
            return Err(Error::Source(super::Error::Protocol));
        }
        Ok(())
    }
    pub fn observe(&mut self) -> Result<Reading> {
        if self.started {
            return Err(Error::Stopped);
        }
        self.started = true;
        // Every exit after this point is terminal, and the native keeper owns
        // the entire Probe. No error path retries, unmaps, restores or releases.
        let info = self.inventory()?;
        self.stage = Stage::Guard1;
        self.guard(&info, 0, 1)?;
        self.stage = Stage::Parent1;
        self.parent(1, &info)?;
        self.stage = Stage::IntxWrite;
        self.write(0x400)?;
        self.stage = Stage::Guard2;
        self.guard(&info, 0x400, 2)?;
        self.stage = Stage::Parent2;
        self.parent(2, &info)?;
        self.stage = Stage::MseWrite;
        self.write(0x402)?;
        self.stage = Stage::Guard3;
        self.guard(&info, 0x402, 3)?;
        self.stage = Stage::Parent3;
        self.parent(3, &info)?;
        self.stage = Stage::Map;
        let (v, r) = self.pci(
            PciRequest {
                op: op::MAP_BAR,
                bdf: BDF as u32,
                a: 0,
                b: 0,
                c: 0,
            },
            1,
        )?;
        if v != 0 || r.bytes.len() != 16 {
            return Err(Error::Mapping);
        }
        let m = self.inner.io.map_retained_bar0_read_only()?;
        self.mapping = Some(m);
        if m.address == 0
            || m.address & 4095 != 0
            || m.size != BAR_BYTES
            || !m.read_only
            || m.address
                .checked_add(m.size)
                .is_none_or(|end| end > dross_abi::USER_TOP)
        {
            return Err(Error::Mapping);
        }
        self.stage = Stage::Load;
        let before_ns = self.inner.time()?;
        self.load_attempted = true;
        let raw = self.inner.io.pgfsm_status_once(m, self.inner.deadline)?;
        // Preserve partial raw data even when the post-load clock has expired.
        self.reading = Some(Reading {
            raw,
            before_ns,
            after_ns: 0,
        });
        let after_ns = self.inner.time()?;
        let result = Reading {
            raw,
            before_ns,
            after_ns,
        };
        self.reading = Some(result);
        if raw > 3 {
            return Err(Error::Status);
        }
        self.stage = Stage::Guard4;
        self.guard(&info, 0x402, 4)?;
        self.stage = Stage::Parent4;
        self.parent(4, &info)?;
        self.inner.time()?;
        self.stage = Stage::Complete;
        self.complete = true;
        Ok(result)
    }
}
pub fn request_allowed(bytes: &[u8]) -> bool {
    if parent::is_request(bytes) {
        return parent::Request::decode(bytes).is_some();
    }
    let Some(r) = PciRequest::decode(bytes) else {
        return false;
    };
    super::request_allowed(bytes)
        || (r.bdf == BDF as u32
            && match r.op {
                op::CONFIG_WRITE => r.a == 4 && r.b == 2 && [0x400, 0x402].contains(&r.c),
                op::MAP_BAR => r.a == 0 && r.b == 0 && r.c == 0,
                _ => false,
            })
}
#[cfg(test)]
mod tests;
