//! Exact already-reset0401 owner; private D0 NoWrite participant only.
use crate::memory_observe::{self, Captured, Guarded, Observer, Refusal};
use crate::{BUDGET_US, Caps, Error, Inventory, Reader, Register, Scan, Snapshot};
pub mod wire;

/// Private retained proof. No caller can invent a baseline or a device identity.
pub struct ResetLease {
    id: Inventory,
    baseline: Captured,
}
fn deadline(io: &mut impl Reader) -> core::result::Result<u64, Refusal> {
    io.now_us()
        .checked_add(BUDGET_US)
        .ok_or(Error::Timeout.into())
}
fn reset_snapshot(
    io: &mut impl Reader,
    id: Inventory,
    end: u64,
) -> core::result::Result<Snapshot, Refusal> {
    let mut s = Scan {
        io,
        id,
        caps: Caps::default(),
        deadline: end,
        last_pmcsr: None,
        last_command: None,
    };
    s.identify()?;
    s.caps = s.capabilities()?;
    let pci = s.gate()?;
    // The mapping is retained from initialization; never remap during phases.
    let gctl = s.read(8, 4, Register::Gctl)?;
    if gctl != 0 {
        return Err(Refusal::Changed);
    }
    let wakeen = s.read(0xc, 2, Register::Wakeen)? as u16;
    let statests = s.read(0xe, 2, Register::Statests)? as u16;
    if wakeen != 0 || statests != 0 || s.read(8, 4, Register::Gctl)? != 0 {
        return Err(Refusal::Changed);
    }
    if s.gate()? != pci {
        return Err(Refusal::Changed);
    }
    Ok(Snapshot {
        pci,
        gctl,
        wakeen,
        statests,
        active: None,
    })
}
impl ResetLease {
    /// Cold boot only, before supplier PM. At most the accepted0400/0402 stores.
    /// Any uncertainty permanently stops the hardware adapter.
    pub fn initialize(
        io: &mut impl Observer,
        id: Inventory,
    ) -> core::result::Result<Self, Refusal> {
        let result = (|| {
            let end = deadline(io)?;
            let baseline = memory_observe::prepare(io, id, end)?;
            let mut guarded = Guarded {
                io,
                id,
                deadline: end,
                baseline,
            };
            guarded.map_read_only(id.bar_base, crate::BAR_BYTES)?;
            reset_snapshot(&mut guarded, id, end)?;
            memory_observe::verify(guarded.io, id, end, baseline, 0x402)?;
            memory_observe::budget(guarded.io, end)?;
            Ok(Self { id, baseline })
        })();
        if result.is_err() {
            io.stop();
        }
        result
    }
    /// Only the accepted Machine Seal/Restore path calls this. The native
    /// adapter temporarily permits READ-only traffic for that accepted phase.
    pub fn revalidate(&self, io: &mut impl Observer) -> core::result::Result<(), Refusal> {
        let result = (|| {
            let end = deadline(io)?;
            let mut guarded = Guarded {
                io,
                id: self.id,
                deadline: end,
                baseline: self.baseline,
            };
            reset_snapshot(&mut guarded, self.id, end)?;
            memory_observe::verify(guarded.io, self.id, end, self.baseline, 0x402)?;
            memory_observe::budget(guarded.io, end)?;
            Ok(())
        })();
        if result.is_err() {
            io.stop();
        }
        result
    }
}

/// The native adapter performs a fresh, reset-only check when called. It must
/// permanently seal its hardware path after quarantine, with all backing held.
pub trait Hardware {
    fn revalidate(&mut self) -> core::result::Result<(), Refusal>;
    fn now_ns(&mut self) -> u64;
    fn quarantine(&mut self);
}
use wire::{Operation, Phase, RESTORE_PROOF, Reply, Request, State, Status};
pub struct Machine {
    state: State,
    phase: Phase,
    epoch: u64,
    generation: u64,
    checked_ns: u64,
    latest: Option<(Request, Reply)>,
}
impl Machine {
    /// Requires the ResetLease's successful cold initialization. The owner
    /// module itself is trusted by its init-held private endpoint, not a public
    /// program-identity or S3 proof.
    pub fn initialized(_proof: &ResetLease, checked_ns: u64) -> Self {
        Self {
            state: State::ResetOwned,
            phase: Phase::Cold,
            epoch: 0,
            generation: 1,
            checked_ns,
            latest: None,
        }
    }
    pub fn failed() -> Self {
        Self {
            state: State::Quarantined,
            phase: Phase::Failed,
            epoch: 0,
            generation: 0,
            checked_ns: 0,
            latest: None,
        }
    }
    fn reply(&self, r: Request, status: Status) -> Reply {
        Reply {
            operation: r.operation,
            epoch: r.epoch,
            sequence: r.sequence,
            status,
            state: self.state,
            phase: self.phase,
            generation: self.generation,
            checked_ns: self.checked_ns,
        }
    }
    pub fn disconnect(&mut self, hardware: &mut impl Hardware) {
        self.state = State::Quarantined;
        self.phase = Phase::Failed;
        self.latest = None;
        hardware.quarantine();
    }
    pub fn handle(&mut self, hardware: &mut impl Hardware, r: Request) -> Reply {
        if let Some((old, reply)) = self.latest
            && old == r
        {
            return reply;
        }
        let result = (|| {
            if self.state == State::Quarantined {
                return Err(Status::Quarantined);
            }
            if r.epoch == 0
                || r.sequence == 0
                || self
                    .latest
                    .is_some_and(|(old, _)| r.sequence <= old.sequence)
            {
                return Err(Status::Sequence);
            }
            match r.operation {
                Operation::Seal => {
                    if r.flags != 0 || self.state != State::ResetOwned || r.epoch <= self.epoch {
                        return Err(Status::State);
                    }
                    hardware.revalidate().map_err(|_| Status::Hardware)?;
                    self.epoch = r.epoch;
                    self.state = State::Sealed;
                    self.phase = Phase::BeforeGpu;
                }
                Operation::Restore => {
                    // Caller attests a completed NoWrite ENTER, checked PCI
                    // D0/BAR restore and successful supplier GPU resume. This
                    // is private-role trust, never a token/public identity proof.
                    if r.flags != RESTORE_PROOF
                        || self.state != State::Sealed
                        || r.epoch != self.epoch
                    {
                        return Err(Status::State);
                    }
                    hardware.revalidate().map_err(|_| Status::Hardware)?;
                    self.state = State::ResetOwned;
                    self.phase = Phase::NoWriteRestored;
                }
                Operation::Query => {
                    if r.flags != 0 || r.epoch != self.epoch {
                        return Err(Status::State);
                    }
                    return Ok(()); // cached only: no BAR/config/MMIO while sealed
                }
            }
            self.generation = self.generation.checked_add(1).ok_or(Status::Sequence)?;
            self.checked_ns = hardware.now_ns();
            Ok(())
        })();
        let status = match result {
            Ok(()) => Status::Ok,
            Err(status) => {
                self.disconnect(hardware);
                status
            }
        };
        let reply = self.reply(r, status);
        self.latest = Some((r, reply));
        reply
    }
}
