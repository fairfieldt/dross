//! SMP2P v1 modem edge: bounded snapshots and fresh-epoch event qualification.
//! Linux v6.12 smp2p.c and sdm845.dtsi. No allocation, mapping or IPC writes.
//! The item numbers and IPC bit are the modem's; the ADSP's edge (5.5) takes its own.

/// What can go wrong reading or publishing an SMP2P item. `qcom_mss::Error` takes these as they are.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Range,
    Format,
    Epoch,
    State,
    Uncertain,
}
pub type Result<T> = core::result::Result<T, Error>;

/// What a remote processor reports: its SMP2P bits (fatal, ready, handover, stop and shutdown
/// acknowledgements) and its watchdog interrupt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Ready,
    Handover,
    Fatal,
    Watchdog,
    StopAck,
    ShutdownAck,
}
pub const INBOUND_ITEM: u16 = 435;
pub const OUTBOUND_ITEM: u16 = 428;
pub const ITEM_BYTES: usize = 340;
pub const IPC_MASK: u32 = 1 << 14;
pub const MAGIC: u32 = 0x504d5324;
pub const SSR_ACK: u32 = 1;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub features: u32,
    pub flags: u32,
    pub valid_entries: u16,
    pub slave_kernel: Option<u32>,
}
fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}
impl Snapshot {
    /// `None` means the remote has not published version1 yet, never "all-zero
    /// ready." Caller copies only a validated340B allocated item with ordered
    /// volatile access and compares publication/header around the bounded copy.
    pub fn parse(b: &[u8]) -> Result<Option<Self>> {
        if b.len() != ITEM_BYTES {
            return Err(Error::Range);
        }
        if b[4] == 0 {
            return Ok(None);
        }
        if word(b, 0) != MAGIC || b[4] != 1 || half(b, 8) != 1 || half(b, 10) != 0 || half(b, 12) != 16 {
            return Err(Error::Format);
        }
        let valid = half(b, 14);
        if valid > 16 {
            return Err(Error::Range);
        }
        let flags = word(b, 16);
        if flags & !3 != 0 {
            return Err(Error::Format);
        }
        let mut slave = None;
        for n in 0..valid as usize {
            let at = 20 + n * 20;
            let name = &b[at..at + 16];
            let end = name.iter().position(|b| *b == 0).ok_or(Error::Format)?;
            if end == 0 {
                return Err(Error::Format);
            }
            for p in 0..n {
                let other = &b[20 + p * 20..36 + p * 20];
                if other[..end] == name[..end] && other.get(end) == Some(&0) {
                    return Err(Error::Format);
                }
            }
            if &name[..end] == b"slave-kernel" {
                if slave.replace(word(b, at + 16)).is_some() {
                    return Err(Error::Format);
                }
            }
        }
        Ok(Some(Self { features: word(b, 4) >> 8, flags, valid_entries: valid, slave_kernel: slave }))
    }
}
/// Complete outbound initial image; publish its version-containing word only
/// after all other fields/entry are visible under a release barrier, then kick.
/// Platform must prove this host-owned item's fresh epoch before replacing it.
pub fn outbound_image() -> [u8; ITEM_BYTES] {
    let mut b = [0; ITEM_BYTES];
    b[..4].copy_from_slice(&MAGIC.to_le_bytes());
    b[4..8].copy_from_slice(&0x101u32.to_le_bytes());
    b[10..12].copy_from_slice(&1u16.to_le_bytes());
    b[12..14].copy_from_slice(&16u16.to_le_bytes());
    b[14..16].copy_from_slice(&1u16.to_le_bytes());
    b[20..33].copy_from_slice(b"master-kernel");
    b
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Effects {
    pub rising: u32,
    pub restart: bool,
    pub ack_flags: Option<u32>,
    pub qualified: bool,
    pub negotiated_features: u32,
}
impl Effects {
    pub fn events(self) -> [Option<Event>; 5] {
        [
            if self.rising & 1 != 0 { Some(Event::Fatal) } else { None },
            if self.rising & 2 != 0 { Some(Event::Ready) } else { None },
            if self.rising & 4 != 0 { Some(Event::Handover) } else { None },
            if self.rising & 8 != 0 { Some(Event::StopAck) } else { None },
            if self.rising & 128 != 0 { Some(Event::ShutdownAck) } else { None },
        ]
    }
}
pub struct Receiver {
    epoch: u64,
    baseline: Option<Snapshot>,
    qualified: bool,
    unpublished: bool,
    last: u32,
    valid: u16,
    flags: u32,
    ack: bool,
    poisoned: bool,
}
impl Receiver {
    /// # Safety
    /// Baseline is a real source-validated remote item snapshot (or proven absent
    /// allocation), captured before the same exclusively owned MSS reset epoch.
    /// Failed/denied/uncaptured reads must not be represented as None. The epoch
    /// owner quiesces prior remote execution; no caller-supplied integer proves it.
    pub unsafe fn before_boot(epoch: u64, baseline: Option<Snapshot>) -> Result<Self> {
        if epoch == 0 {
            return Err(Error::Epoch);
        }
        Ok(Self {
            epoch,
            baseline,
            qualified: false,
            unpublished: false,
            last: baseline.and_then(|s| s.slave_kernel).unwrap_or(0),
            valid: baseline.map(|s| s.valid_entries).unwrap_or(0),
            flags: baseline.map(|s| s.flags).unwrap_or(0),
            ack: false,
            poisoned: false,
        })
    }
    /// A qualified receiver's state, for the owner's next run; `resume` takes it back. `unpublished` only says how
    /// the receiver qualified (the remote's item appeared after the baseline, as on every cold start), so it doesn't
    /// stop a save; the 6T's boot 36 refused its handoff on exactly that.
    pub fn save(&self) -> Option<[u64; 4]> {
        (self.qualified && !self.poisoned)
            .then(|| [self.epoch, self.last as u64, self.valid as u64 | (self.ack as u64) << 32, self.flags as u64])
    }
    /// # Safety
    /// `saved` is what `save` returned in an earlier run of the same owner, on the same remote run (epoch): the
    /// receiver was qualified then and the remote hasn't been reset since.
    pub unsafe fn resume(saved: [u64; 4]) -> Result<Self> {
        let [epoch, last, valid, flags] = saved;
        if epoch == 0 || last > u32::MAX as u64 || flags > u32::MAX as u64 || (valid & 0xffff_ffff) > 16 || valid >> 33 != 0 {
            return Err(Error::Range);
        }
        Ok(Self {
            epoch,
            baseline: None,
            qualified: true,
            unpublished: false,
            last: last as u32,
            valid: valid as u16,
            flags: flags as u32,
            ack: valid >> 32 != 0,
            poisoned: false,
        })
    }
    /// Current decoded peer state, qualified by this receiver's real reset epoch.
    /// This alone grants no authentication/power/transport authority.
    pub fn qualified_ready(&self)->bool{self.qualified && !self.poisoned && self.last&3==2}
    pub fn observe(&mut self, epoch: u64, snapshot: Option<Snapshot>, out_flags: u32) -> Result<Effects> {
        if epoch != self.epoch {
            return Err(Error::Epoch);
        }
        if self.poisoned {
            return Err(Error::Uncertain);
        }
        let Some(s) = snapshot else {
            self.unpublished = true;
            if self.qualified {
                self.poisoned = true;
                return Err(Error::Uncertain);
            }
            return Ok(Effects {
                rising: 0,
                restart: false,
                ack_flags: None,
                qualified: false,
                negotiated_features: 0,
            });
        };
        let supports_ssr = s.features & SSR_ACK != 0;
        let changed_restart = supports_ssr && (s.flags ^ self.flags) & 1 != 0;
        if self.qualified && (changed_restart || s.valid_entries < self.valid) {
            self.poisoned = true;
            return Ok(Effects {
                rising: 0,
                restart: true,
                ack_flags: None,
                qualified: false,
                negotiated_features: s.features & SSR_ACK,
            });
        }
        if !self.qualified {
            // Merely attaching to an already-published ready bit is not a fresh edge.
            if self.baseline.is_none() || self.unpublished || changed_restart {
                self.qualified = true;
                self.last = 0;
            }
        }
        let value = s.slave_kernel.unwrap_or(0);
        let rising = if self.qualified { value & !self.last } else { 0 };
        self.last = value;
        self.valid = s.valid_entries;
        self.flags = s.flags;
        let restart_bit = s.flags & 1 != 0;
        let ack_flags = if supports_ssr && self.qualified && restart_bit != self.ack {
            self.ack = restart_bit;
            Some((out_flags & !2) | if self.ack { 2 } else { 0 })
        } else {
            None
        };
        Ok(Effects {
            rising,
            restart: false,
            ack_flags,
            qualified: self.qualified,
            negotiated_features: s.features & SSR_ACK,
        })
    }
}
