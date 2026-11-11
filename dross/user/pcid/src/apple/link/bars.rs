// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed Wi-Fi BAR0/BAR2 size-and-restore gate. No assignment or decode enable.
//! Linux fc0a0695 probe.c::__pci_size_bars supplies the per-dword ordering.
use super::*;
use crate::apple::{self, Header, ReadHost};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarWord {
    Bar0Low,
    Bar0High,
    Bar2Low,
    Bar2High,
}
impl BarWord {
    pub const ALL: [Self; 4] = [Self::Bar0Low, Self::Bar0High, Self::Bar2Low, Self::Bar2High];
    pub const fn offset(self) -> u16 {
        match self {
            Self::Bar0Low => 0x10,
            Self::Bar0High => 0x14,
            Self::Bar2Low => 0x18,
            Self::Bar2High => 0x1c,
        }
    }
    pub const fn original(self) -> u32 {
        match self {
            Self::Bar0Low | Self::Bar2Low => 4,
            Self::Bar0High | Self::Bar2High => 0,
        }
    }
    fn mask_allowed(self, mask: u32) -> bool {
        match self {
            Self::Bar0Low | Self::Bar2Low => mask & 15 == 4,
            Self::Bar0High | Self::Bar2High => true,
        }
    }
}

/// The native adapter checks each guard MMIO read against this same clock.
/// write() itself is one fixed-offset store and fence, with no intervening RPC.
pub trait SizingIo {
    fn now(&mut self) -> u64;
    fn read(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<u32, Fault>;
    fn prepare_store(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<(), Fault>;
    fn write(&mut self, value: u32) -> Result<(), Fault>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WordSize {
    pub word: BarWord,
    pub original: u32,
    pub mask: u32,
    pub restored: u32,
    pub started_ns: u64,
    pub finished_ns: u64,
}

/// A successful cycle restores and reads back its exact original dword before
/// moving to the next one. An error stops immediately; there is no error-path
/// rollback, late restoration, retry or claim that the group is quiescent.
pub fn execute_size_word(
    io: &mut impl SizingIo,
    word: BarWord,
    deadline: u64,
    clock: &mut ClockGuard,
) -> Result<WordSize, Fault> {
    let started_ns = clock.observe(io.now(), deadline)?;
    if deadline == u64::MAX || deadline - started_ns > MAX_RUN_NS {
        return Err(Fault::Deadline);
    }
    let original = io.read(deadline, clock);
    clock.observe(io.now(), deadline)?;
    let original = original?;
    if original != word.original() {
        return Err(Fault::Bar);
    }
    let preparation = io.prepare_store(deadline, clock);
    clock.observe(io.now(), deadline)?;
    preparation?;
    clock.observe(io.now(), deadline)?;
    let store = io.write(u32::MAX);
    clock.observe(io.now(), deadline)?;
    store?;
    let mask = io.read(deadline, clock);
    clock.observe(io.now(), deadline)?;
    let mask = mask?;
    if !word.mask_allowed(mask) {
        return Err(Fault::Bar);
    }
    // Do not restore against an unexpectedly changed sizing response. This
    // extra read is stricter than Linux's unguarded original-value store.
    let still = io.read(deadline, clock);
    clock.observe(io.now(), deadline)?;
    if still? != mask {
        return Err(Fault::Readback);
    }
    let preparation = io.prepare_store(deadline, clock);
    clock.observe(io.now(), deadline)?;
    preparation?;
    clock.observe(io.now(), deadline)?;
    let store = io.write(original);
    clock.observe(io.now(), deadline)?;
    store?;
    let restored = io.read(deadline, clock);
    let finished_ns = clock.observe(io.now(), deadline)?;
    let restored = restored?;
    if restored != original {
        return Err(Fault::Readback);
    }
    Ok(WordSize {
        word,
        original,
        mask,
        restored,
        started_ns,
        finished_ns,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarSize {
    pub offset: u16,
    pub mask_low: u32,
    pub mask_high: u32,
    pub bytes: u64,
}
impl BarSize {
    pub fn from_words(low: WordSize, high: WordSize) -> Result<Self, Fault> {
        if !matches!(
            (low.word, high.word),
            (BarWord::Bar0Low, BarWord::Bar0High) | (BarWord::Bar2Low, BarWord::Bar2High)
        ) || low.original != 4
            || low.restored != 4
            || high.original != 0
            || high.restored != 0
            || low.mask & 15 != 4
            || low.started_ns > low.finished_ns
            || low.finished_ns > high.started_ns
            || high.started_ns > high.finished_ns
        {
            return Err(Fault::Bar);
        }
        let mask = ((high.mask as u64) << 32) | (low.mask & !15) as u64;
        let bytes = (!mask).wrapping_add(1);
        if bytes < 16 || !bytes.is_power_of_two() || mask != !(bytes - 1) {
            return Err(Fault::Bar);
        }
        Ok(Self {
            offset: low.word.offset(),
            mask_low: low.mask,
            mask_high: high.mask,
            bytes,
        })
    }
}

pub trait BarHardware: Hardware + ReadHost {
    fn size_word(
        &mut self,
        word: BarWord,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<WordSize, Fault>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarSnapshot {
    pub root: Header,
    pub wifi: Header,
    pub bluetooth: Header,
    pub msi_config: u32,
    pub routes: [u32; RID2SID_ENTRIES],
}
impl BarSnapshot {
    fn admitted(self) -> bool {
        self.root.vendor() == 0x106b
            && self.root.device() == 0x100c
            && self.root.class() == 0x060400
            && self.root.header_type() == 1
            && self.root.words[6] & 0x00ffffff == ROOT_BUS_NUMBERS
            && self.wifi.validate_endpoint(apple::WIFI_BDF).is_ok()
            && self.bluetooth.validate_endpoint(apple::BT_BDF).is_ok()
            && self.wifi.class() == 0x028000
            && self.bluetooth.class() == 0x028000
            && [self.root, self.wifi, self.bluetooth]
                .iter()
                .all(|h| h.command() == 0)
            && self.wifi.raw_bars() == [4, 0, 4, 0, 0, 0]
            && self.msi_config != u32::MAX
            && self.msi_config & 1 == 0
            && self.routes.iter().all(|r| r & (1 << 31) == 0)
    }
    pub(super) fn stable_eq(self, after: Self) -> bool {
        fn header(a: Header, b: Header, bridge: bool) -> bool {
            a.words
                .iter()
                .zip(b.words)
                .enumerate()
                .all(|(index, (x, y))| {
                    // PCI_STATUS and bridge PCI_SEC_STATUS may change autonomously.
                    let mask = if index == 1 || (bridge && index == 7) {
                        0xffff
                    } else {
                        u32::MAX
                    };
                    x & mask == y & mask
                })
        }
        header(self.root, after.root, true)
            && header(self.wifi, after.wifi, false)
            && header(self.bluetooth, after.bluetooth, false)
            && self.msi_config == after.msi_config
            && self.routes == after.routes
    }
    fn unchanged(self, after: Self) -> bool {
        after.admitted() && self.stable_eq(after)
    }
}
#[derive(Clone, Copy)]
pub(super) struct SizeReceipt {
    pub snapshot: BarSnapshot,
    pub sizes: [BarSize; 2],
    pub finished_ns: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizingProof {
    pub before: BarSnapshot,
    pub after: BarSnapshot,
    pub words: [WordSize; 4],
    pub sizes: [BarSize; 2],
    pub started_ns: u64,
    pub finished_ns: u64,
}
impl<H: BarHardware> Engine<H> {
    pub(super) fn sizing_snapshot(&mut self, deadline: u64) -> Result<BarSnapshot, Fault> {
        if self.port(deadline)?.block().is_some() {
            return Err(Fault::Hardware);
        }
        let mut headers = [Header { words: [0; 16] }; 3];
        for (header, bdf) in
            headers
                .iter_mut()
                .zip([apple::ROOT_BDF, apple::WIFI_BDF, apple::BT_BDF])
        {
            for (index, word) in header.words.iter_mut().enumerate() {
                *word = self.checked(deadline, |h| {
                    h.config32(bdf, (index * 4) as u16).map_err(|_| Fault::Bar)
                })?;
            }
        }
        let msi_config = self.checked(deadline, |h| h.read(Register::MsiConfig))?;
        let mut routes = [0; RID2SID_ENTRIES];
        for (index, word) in routes.iter_mut().enumerate() {
            *word = self.checked(deadline, |h| h.route(index))?;
        }
        Ok(BarSnapshot {
            root: headers[0],
            wifi: headers[1],
            bluetooth: headers[2],
            msi_config,
            routes,
        })
    }
    pub fn size_wifi_bars(&mut self, deadline: u64) -> Result<SizingProof, Failure> {
        if self.phase != Phase::Numbered {
            return Err(self.failure(Fault::Reused));
        }
        if self.deadline != Some(deadline) {
            return Err(self.failure(Fault::Deadline));
        }
        self.phase = Phase::Sizing;
        self.size_inner(deadline)
            .map_err(|fault| self.failure(fault))
    }
    fn size_inner(&mut self, deadline: u64) -> Result<SizingProof, Fault> {
        let started_ns = self.time(deadline)?;
        let before = self.sizing_snapshot(deadline)?;
        if !before.admitted() {
            return Err(Fault::Bar);
        }
        let mut words = [None; 4];
        for (slot, word) in words.iter_mut().zip(BarWord::ALL) {
            if self.port(deadline)?.block().is_some() {
                return Err(Fault::Hardware);
            }
            self.time(deadline)?;
            self.retained = true;
            let result = self.hardware.size_word(word, deadline, &mut self.clock);
            let observed_ns = self.time(deadline)?;
            let result = result?;
            if result.word != word
                || result.original != word.original()
                || result.restored != result.original
                || result.started_ns < started_ns
                || result.finished_ns > observed_ns
            {
                return Err(Fault::Bar);
            }
            *slot = Some(result);
        }
        let words = words.map(Option::unwrap);
        let sizes = [
            BarSize::from_words(words[0], words[1])?,
            BarSize::from_words(words[2], words[3])?,
        ];
        let after = self.sizing_snapshot(deadline)?;
        if !before.unchanged(after) || self.port(deadline)?.block().is_some() {
            return Err(Fault::Bar);
        }
        let finished_ns = self.time(deadline)?;
        self.sized = Some(SizeReceipt {
            snapshot: after,
            sizes,
            finished_ns,
        });
        self.phase = Phase::Sized;
        Ok(SizingProof {
            before,
            after,
            words,
            sizes,
            started_ns,
            finished_ns,
        })
    }
}
