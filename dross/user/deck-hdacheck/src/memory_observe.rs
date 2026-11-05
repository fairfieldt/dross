//! Separate cold observation sequence: PCI command INTx mask/MSE only.
//! Does not grant HDA inactivity, DMA-drain, runtime audio or D3/S3 authority.
use crate::{BUDGET_US, Caps, Error, Inventory, Reader, Scan, Snapshot};

type Result<T> = core::result::Result<T, Refusal>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Read(Error),
    Command,
    Power,
    Interrupt,
    Pending,
    Status,
    Changed,
    Readback,
}
impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        Self::Read(error)
    }
}

/// The only possible stores. Both target0401, offset04, width2 in the native
/// adapter; no caller-selected register or command value exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    MaskIntx,
    EnableMemory,
}
impl Command {
    pub const fn value(self) -> u16 {
        match self {
            Self::MaskIntx => 0x0400,
            Self::EnableMemory => 0x0402,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Captured,
    Qualified,
    MaskRequested,
    MaskConfirmed,
    MemoryRequested,
    MemoryConfirmed,
    SnapshotComplete,
    GuardRefused,
    Stopped,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub command: u16,
    pub pmcsr: u16,
    pub status: u16,
    pub msi_control: u16,
    pub device_status: u16,
    pub link_status: u16,
}
/// Native implementation must permanently refuse ALL device traffic after
/// stop(), on success or error, while retaining its quiet endpoint/mapping.
pub trait Observer: Reader {
    fn command(&mut self, command: Command) -> crate::Result<()>;
    fn stop(&mut self);
    fn stage(&mut self, stage: Stage, facts: Option<Facts>);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    caps: Caps,
    head: u16,
    offsets: [u16; 4],
    headers: [u32; 4],
    vendor_payload: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Captured {
    layout: Layout,
    pub(crate) facts: Facts,
}

fn capture(io: &mut impl Reader, id: Inventory, deadline: u64) -> Result<Captured> {
    let mut s = Scan {
        io,
        id,
        caps: Caps::default(),
        deadline,
        last_pmcsr: None,
        last_command: None,
    };
    s.identify()?;
    let caps = s.capabilities()?;
    let head = s.cfg(0x34, 1)? as u16;
    let mut layout = Layout {
        caps,
        head,
        offsets: [0; 4],
        headers: [0; 4],
        vendor_payload: 0,
    };
    let mut next = head;
    // The existing strict parser has proved precisely these four bounded,
    // nonoverlapping known capabilities; retain full headers/immutable layout.
    for i in 0..4 {
        if next == 0 {
            return Err(Refusal::Changed);
        }
        let h = s.cfg(next, 4)?;
        layout.offsets[i] = next;
        layout.headers[i] = h;
        if h & 0xff == 9 {
            layout.vendor_payload = s.cfg(next + 4, 4)?;
        }
        next = ((h >> 8) & 0xff) as u16;
    }
    if next != 0 {
        return Err(Refusal::Changed);
    }
    let facts = Facts {
        command: s.cfg(4, 2)? as u16,
        pmcsr: s.cfg(caps.pm + 4, 2)? as u16,
        status: s.cfg(6, 2)? as u16,
        msi_control: s.cfg(caps.msi + 2, 2)? as u16,
        device_status: s.cfg(caps.pcie + 10, 2)? as u16,
        link_status: s.cfg(caps.pcie + 18, 2)? as u16,
    };
    Ok(Captured { layout, facts })
}
fn guards(f: Facts, expected: u16) -> Result<()> {
    // Never clear an active bus master or power up an unowned controller.
    if f.command != expected {
        return Err(Refusal::Command);
    }
    if f.pmcsr & 0x8103 != 0 {
        return Err(Refusal::Power);
    }
    if f.status & 8 != 0 || f.msi_control & 1 != 0 {
        return Err(Refusal::Interrupt);
    }
    if f.device_status & 0x20 != 0 || f.link_status & 0x0800 != 0 {
        return Err(Refusal::Pending);
    }
    if f.status & 0xf900 != 0 || f.device_status & 0xf != 0 {
        return Err(Refusal::Status);
    }
    Ok(())
}
pub(crate) fn verify(
    io: &mut impl Observer,
    id: Inventory,
    deadline: u64,
    baseline: Captured,
    expected: u16,
) -> Result<Captured> {
    let now = capture(io, id, deadline)?;
    if now.facts.command != expected {
        io.stage(Stage::GuardRefused, Some(now.facts));
        return Err(Refusal::Readback);
    }
    if let Err(error) = guards(now.facts, expected) {
        io.stage(Stage::GuardRefused, Some(now.facts));
        return Err(error);
    }
    let mut expected_capture = baseline;
    expected_capture.facts.command = expected;
    if now != expected_capture {
        io.stage(Stage::GuardRefused, Some(now.facts));
        return Err(Refusal::Changed);
    }
    Ok(now)
}
pub(crate) fn budget(io: &mut impl Reader, deadline: u64) -> Result<()> {
    if io.now_us() >= deadline {
        Err(Error::Timeout.into())
    } else {
        Ok(())
    }
}

/// Guard every BAR mapping/MMIO access with a new full PCI-only capture. The
/// underlying reader is never recursively wrapped and never sees an unchecked
/// MMIO access. One deadline covers qualification, stores and the entire scan.
pub(crate) struct Guarded<'a, T> {
    pub(crate) io: &'a mut T,
    pub(crate) id: Inventory,
    pub(crate) deadline: u64,
    pub(crate) baseline: Captured,
}
impl<T: Observer> Reader for Guarded<'_, T> {
    fn config(&mut self, at: u16, width: u8) -> crate::Result<u32> {
        self.io.config(at, width)
    }
    fn map_read_only(&mut self, base: u64, size: usize) -> crate::Result<()> {
        verify(self.io, self.id, self.deadline, self.baseline, 0x402).map_err(read_error)?;
        budget(self.io, self.deadline).map_err(read_error)?;
        self.io.map_read_only(base, size)
    }
    fn mmio(&mut self, at: usize, width: u8) -> crate::Result<u32> {
        verify(self.io, self.id, self.deadline, self.baseline, 0x402).map_err(read_error)?;
        budget(self.io, self.deadline).map_err(read_error)?;
        self.io.mmio(at, width)
    }
    fn now_us(&mut self) -> u64 {
        self.io.now_us()
    }
    fn observed(&mut self, r: crate::Register, v: u32) {
        self.io.observed(r, v);
    }
}
// The original Reader error ABI remains unchanged. Preserve structured typed
// refusals in phase logs; during the familiar-register scan any new guard
// refusal stops it as Changed rather than claiming a valid partial snapshot.
fn read_error(error: Refusal) -> Error {
    match error {
        Refusal::Read(e) => e,
        _ => Error::Changed,
    }
}

pub(crate) fn prepare(io: &mut impl Observer, id: Inventory, deadline: u64) -> Result<Captured> {
    id.validate()?;
    let baseline = capture(io, id, deadline)?;
    io.stage(Stage::Captured, Some(baseline.facts));
    if ![0, 0x400].contains(&baseline.facts.command) {
        return Err(Refusal::Command);
    }
    guards(baseline.facts, baseline.facts.command)?;
    let second = capture(io, id, deadline)?;
    guards(second.facts, baseline.facts.command)?;
    if second != baseline {
        return Err(Refusal::Changed);
    }
    io.stage(Stage::Qualified, Some(baseline.facts));
    if baseline.facts.command == 0 {
        budget(io, deadline)?;
        io.stage(Stage::MaskRequested, Some(baseline.facts));
        verify(io, id, deadline, baseline, 0)?;
        budget(io, deadline)?;
        // No retry: a failed/late reply can mean the write already executed.
        io.command(Command::MaskIntx)?;
        let masked = verify(io, id, deadline, baseline, 0x400)?;
        io.stage(Stage::MaskConfirmed, Some(masked.facts));
    }
    // Separate fresh capture between the acknowledged mask and MSE store.
    let masked = verify(io, id, deadline, baseline, 0x400)?;
    budget(io, deadline)?;
    io.stage(Stage::MemoryRequested, Some(masked.facts));
    verify(io, id, deadline, baseline, 0x400)?;
    budget(io, deadline)?;
    io.command(Command::EnableMemory)?;
    let enabled = verify(io, id, deadline, baseline, 0x402)?;
    io.stage(Stage::MemoryConfirmed, Some(enabled.facts));
    Ok(baseline)
}

fn run(io: &mut impl Observer, id: Inventory, deadline: u64) -> Result<Snapshot> {
    let baseline = prepare(io, id, deadline)?;
    let enabled = verify(io, id, deadline, baseline, 0x402)?;
    let mut reader = Guarded {
        io,
        id,
        deadline,
        baseline,
    };
    let snapshot = crate::snapshot_before(&mut reader, id, deadline)?;
    verify(reader.io, id, deadline, baseline, 0x402)?;
    budget(reader.io, deadline)?;
    reader
        .io
        .stage(Stage::SnapshotComplete, Some(enabled.facts));
    Ok(snapshot)
}

/// Optional candidate binary calls this exactly once. Neither successful scan
/// nor refusal permits traffic after return; all owned backing stays retained.
/// Only LIST/OPEN precede this5s budget, each with its own1s reply deadline.
pub fn snapshot(io: &mut impl Observer, id: Inventory) -> Result<Snapshot> {
    let result = match io.now_us().checked_add(BUDGET_US) {
        Some(deadline) => run(io, id, deadline),
        None => Err(Error::Timeout.into()),
    };
    io.stop();
    io.stage(Stage::Stopped, None);
    result
}
