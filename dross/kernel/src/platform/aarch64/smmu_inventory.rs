// SPDX-License-Identifier: GPL-2.0-only
//! Qualified read-only Apps-SMMU namespace inventory; no mutation authority.
//! Arm IHI0062D.c §§2.6.2,8.2,9.6.24,10.1,16.5.29: visible NS banks include
//! their public GR1 attributes and nondestructive32-bit SCTLR. No TTBR,
//! CONTEXTIDR, foreign FSR, secure alias, debug interface or write exists here.
//! Exact scope/evidence: results/oneplus-6/port-20261111/storage/
//! smmu-{namespace-reference,foreign-gr1-scope,v500-model-review}.json.

// VMID16EN, HYPMODE, extended-SID enable and CLIENTPD must remain off
// throughout fixed Apps namespace custody, including later map/Drop checks.
pub(super) const FORBIDDEN_CONTROL: u32 = (1 << 31) | (1 << 30) | (1 << 3) | 1;
pub const BANKS: usize = 45;
pub const STREAMS: usize = 76;
pub(super) const CONTEXT_BASE: u64 = 0x40000;
pub(super) const PAGE: u64 = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unsupported,
    Busy,
    Fault,
    TimedOut,
    Transport,
}

/// Read only, relative to source-admitted Apps SMMU15000000+80000.
pub trait ReadRegisters {
    fn read32(&mut self, offset: u64) -> Result<u32, Error>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Stream {
    pub(super) smr: u32,
    pub(super) s2cr: u32,
}
impl Stream {
    const EMPTY: Self = Self { smr: 0, s2cr: 0 };
    pub(super) fn valid(self) -> bool {
        self.smr & (1 << 31) != 0
    }
    pub(super) fn translating(self) -> bool {
        self.valid() && (self.s2cr >> 16) & 3 == 0
    }
    pub(super) fn bank(self) -> usize {
        (self.s2cr & 255) as usize
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Bank {
    pub(super) cbar: u32,
    pub(super) cba2r: u32,
    pub(super) sctlr: u32,
}
impl Bank {
    const EMPTY: Self = Self { cbar: 0, cba2r: 0, sctlr: 0 };
    pub(super) fn enabled(self) -> bool {
        self.sctlr & 1 != 0
    }
    pub(super) fn vmid(self) -> u8 {
        self.cbar as u8
    }
}

/// Private complete snapshot, constructed only by the bounded reader below.
/// No TTBR, CONTEXTIDR, fault history or secure alias is read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub(super) control: u32,
    pub(super) streams: [Stream; STREAMS],
    pub(super) banks: [Bank; BANKS],
}

/// Observe source-qualified public NS state; cached data grants no DMA authority.
///
/// # Safety
/// Caller must own the real kernel UFS power+safe-stop receipt and finite boot
/// guard, have validated the exact FDT/NS aperture, and hold the sole Apps-SMMU
/// configuration lock. Board admission must reject static/XPU-only CB policy
/// before this complete visible NS SCTLR/GR1 read scope. Architected GR0 must be
/// available (no secure-only GASRAE). No foreign context can be XPU-inaccessible.
/// No privileged model/firmware contract is manufactured by this function.
pub unsafe fn observe(io: &mut impl ReadRegisters) -> Result<Snapshot, Error> {
    let control = io.read32(0)?;
    let id0 = io.read32(0x20)?;
    let id1 = io.read32(0x24)?;
    let id2 = io.read32(0x28)?;
    // Exact actual Apps geometry: S1-only,4KiB pages,45NS CBs,76SMRs,
    // 512KiB aperture; ID2.VMID16S=0 and sCR0.VMID16EN/HYPMODE=0.
    if id0 != 0x4c017e4c || id1 != 0x5000002d || id2 != 0x5555 || control & FORBIDDEN_CONTROL != 0 {
        return Err(Error::Unsupported);
    }
    let mut snapshot = Snapshot { control, streams: [Stream::EMPTY; STREAMS], banks: [Bank::EMPTY; BANKS] };
    for (index, stream) in snapshot.streams.iter_mut().enumerate() {
        stream.smr = io.read32(0x800 + index as u64 * 4)?;
        stream.s2cr = io.read32(0xc00 + index as u64 * 4)?;
        if stream.valid() {
            let kind = (stream.s2cr >> 16) & 3;
            if stream.smr & 0x8000 != 0 || kind == 3 || (kind == 0 && stream.bank() >= BANKS) {
                return Err(Error::Unsupported);
            }
        }
    }
    for (index, bank) in snapshot.banks.iter_mut().enumerate() {
        bank.cbar = io.read32(0x1000 + index as u64 * 4)?;
        bank.cba2r = io.read32(0x1800 + index as u64 * 4)?;
        bank.sctlr = io.read32(CONTEXT_BASE + index as u64 * PAGE)?;
    }
    Ok(snapshot)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub vmid0_enabled: usize,
    pub vmid0_referenced: usize,
    pub disabled_unreferenced_vmid0_s1: usize,
}
/// Lossless bounded range encoding. Every stream and bank appears exactly once;
/// repeated zero/inherited rows are compressed without omitting raw fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Row {
    Control(u32),
    Streams { first: usize, last: usize, smr: u32, s2cr: u32 },
    Banks { first: usize, last: usize, cbar: u32, cba2r: u32, sctlr: u32 },
    Counts(Counts),
}
impl Snapshot {
    pub fn counts(&self) -> Counts {
        let mut referenced = [false; BANKS];
        for stream in self.streams {
            if stream.translating() {
                referenced[stream.bank()] = true;
            }
        }
        let mut counts = Counts::default();
        for (index, bank) in self.banks.iter().enumerate() {
            if bank.vmid() != 0 {
                continue;
            }
            counts.vmid0_enabled += usize::from(bank.enabled());
            counts.vmid0_referenced += usize::from(referenced[index]);
            // A candidate count, never a grant or mutation receipt. The old
            // namespace must already be VMID0/S1/nonHYPC for initial local
            // maintenance before any attribute/table change (§5.1).
            if !bank.enabled()
                && !referenced[index]
                && bank.cbar & ((3 << 16) | (1 << 10)) == 1 << 16
                && bank.cba2r & !1 == 0
            {
                counts.disabled_unreferenced_vmid0_s1 += 1;
            }
        }
        counts
    }
    /// Pure cached output: at most1+76+45+1 rows, no MMIO and no allocation.
    pub fn report(&self, mut output: impl FnMut(Row)) {
        output(Row::Control(self.control));
        let mut first = 0;
        while first < STREAMS {
            let mut last = first;
            while last + 1 < STREAMS && self.streams[last + 1] == self.streams[first] {
                last += 1;
            }
            let s = self.streams[first];
            output(Row::Streams { first, last, smr: s.smr, s2cr: s.s2cr });
            first = last + 1;
        }
        let mut first = 0;
        while first < BANKS {
            let mut last = first;
            while last + 1 < BANKS && self.banks[last + 1] == self.banks[first] {
                last += 1;
            }
            let b = self.banks[first];
            output(Row::Banks { first, last, cbar: b.cbar, cba2r: b.cba2r, sctlr: b.sctlr });
            first = last + 1;
        }
        output(Row::Counts(self.counts()));
    }
}

impl Snapshot {
    /// Cached new values only for changed rows; apply to a previous full report
    /// to reconstruct this snapshot. Equal snapshots emit nothing. At most123
    /// rows, no MMIO/allocation; unchanged full snapshot is never printed twice.
    pub fn report_changes(&self, previous: &Self, mut output: impl FnMut(Row)) {
        if self == previous {
            return;
        }
        if self.control != previous.control {
            output(Row::Control(self.control));
        }
        let mut first = 0;
        while first < STREAMS {
            if self.streams[first] == previous.streams[first] {
                first += 1;
                continue;
            }
            let mut last = first;
            while last + 1 < STREAMS
                && self.streams[last + 1] != previous.streams[last + 1]
                && self.streams[last + 1] == self.streams[first]
            {
                last += 1;
            }
            let s = self.streams[first];
            output(Row::Streams { first, last, smr: s.smr, s2cr: s.s2cr });
            first = last + 1;
        }
        let mut first = 0;
        while first < BANKS {
            if self.banks[first] == previous.banks[first] {
                first += 1;
                continue;
            }
            let mut last = first;
            while last + 1 < BANKS
                && self.banks[last + 1] != previous.banks[last + 1]
                && self.banks[last + 1] == self.banks[first]
            {
                last += 1;
            }
            let b = self.banks[first];
            output(Row::Banks { first, last, cbar: b.cbar, cba2r: b.cba2r, sctlr: b.sctlr });
            first = last + 1;
        }
        output(Row::Counts(self.counts()));
    }
}

/// Camera output pacing for already-cached rows only. Every25rows the caller
/// pauses before the next page. It never re-observes hardware, drops a row or
/// accepts a runtime page-size option. Maximum123rows/full snapshot =>4pauses.
pub struct CameraPages<F, P> {
    output: F,
    pause: P,
    rows: usize,
}
impl<F: FnMut(Row), P: FnMut()> CameraPages<F, P> {
    pub fn new(output: F, pause: P) -> Self {
        Self { output, pause, rows: 0 }
    }
    pub fn row(&mut self, row: Row) {
        if self.rows != 0 && self.rows % 25 == 0 {
            (self.pause)();
        }
        (self.output)(row);
        self.rows += 1;
    }
}
