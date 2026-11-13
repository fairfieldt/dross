//! SMP2P v1 LPASS edge: bounded snapshots and fresh-epoch event qualification.
//! Linux v6.12 smp2p.c and sdm845.dtsi. No allocation, mapping or IPC writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Range,
    Format,
    Epoch,
    State,
    Uncertain,
}
pub type Result<T> = core::result::Result<T, Error>;
pub const INBOUND_ITEM: u16 = 443;
pub const OUTBOUND_ITEM: u16 = 429;
pub const ITEM_BYTES: usize = 340;
pub const IPC_MASK: u32 = 1 << 10;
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
        if word(b, 0) != MAGIC || b[4] != 1 || half(b, 8) != 2 || half(b, 10) != 0 || half(b, 12) != 16 {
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
    b[10..12].copy_from_slice(&2u16.to_le_bytes());
    b[12..14].copy_from_slice(&16u16.to_le_bytes());
    b[14..16].copy_from_slice(&1u16.to_le_bytes());
    b[20..33].copy_from_slice(b"master-kernel");
    b
}
/// Version/features word of `outbound_image`: version 1, SSR_ACK offered.
pub const OUTBOUND_WORD: u32 = 0x101;
/// Linux v6.12 qcom_smp2p_negotiate (`out->features &= in->features`) and R11
/// smp2p_do_negotiation: once the peer has published version 1, the outbound
/// features become the common subset. A peer that waits for equal feature
/// words would otherwise never finish negotiating or create slave-kernel.
/// Returns the word to publish at offset 4 when it differs from `current`.
pub fn negotiated_word(current: u32, peer: &Snapshot) -> Option<u32> {
    let word = (current & 0xff) | ((((current >> 8) & peer.features) & SSR_ACK) << 8);
    (word != current).then_some(word)
}
/// Peer slave-kernel bits (R11 qcom,gpio-err-fatal/err-ready/proxy-unvote/stop-ack).
pub const FATAL: u32 = 1 << 0;
pub const READY: u32 = 1 << 1;
pub const HANDOVER: u32 = 1 << 2;
pub const STOP_ACK: u32 = 1 << 3;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Effects {
    pub rising: u32,
    pub restart: bool,
    pub ack_flags: Option<u32>,
    pub qualified: bool,
    pub negotiated_features: u32,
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
    authenticated: bool,
}
impl Receiver {
    /// # Safety
    /// Baseline is a real source-validated host2 remote item443 snapshot (or proven absent
    /// allocation), captured before the same exclusively owned cold Initialized/Start epoch.
    /// Failed/denied/uncaptured reads must not be represented as None. The epoch
    /// owner holds actual cold InitImage/MemSetup/Start authority. This pure constructor proves no reset or quiescence; actual native AuthAndReset raw00 is independently mandatory.
    pub unsafe fn before_auth(epoch: u64, baseline: Option<Snapshot>) -> Result<Self> {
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
            authenticated: false,
        })
    }
    /// Current decoded peer state, qualified by this receiver's real reset epoch.
    /// This alone grants no authentication/power/transport authority.
    pub fn qualified_ready(&self) -> bool {
        self.authenticated && self.qualified && !self.poisoned && self.last & 3 == 2
    }
    /// # Safety
    /// Native owner has captured actual issued PAS1 AuthAndReset rawA0=0/A1=0
    /// for THIS epoch under the SAME live original guard and current power.
    /// This pure transition is neither a secure-call receipt nor a capability.
    pub unsafe fn authenticated(&mut self, epoch: u64) -> Result<()> {
        if epoch != self.epoch {
            return Err(Error::Epoch);
        }
        if self.authenticated || self.poisoned {
            return Err(Error::State);
        }
        self.authenticated = true;
        Ok(())
    }
    pub fn observe(&mut self, epoch: u64, snapshot: Option<Snapshot>, out_flags: u32) -> Result<Effects> {
        if !self.authenticated {
            return Err(Error::State);
        }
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
        if s.slave_kernel.is_some_and(|v| v & 1 != 0) {
            self.poisoned = true;
            return Err(Error::Uncertain);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    fn peer(value: u32, flags: u32) -> Snapshot {
        Snapshot { features: 1, flags, valid_entries: 1, slave_kernel: Some(value) }
    }
    #[test]
    fn header_roles_and_bounded_parser() {
        let out = outbound_image();
        assert_eq!(u16::from_le_bytes(out[8..10].try_into().unwrap()), 0);
        assert_eq!(u16::from_le_bytes(out[10..12].try_into().unwrap()), 2);
        assert_eq!(OUTBOUND_ITEM, 429);
        assert_eq!(INBOUND_ITEM, 443);
        assert_eq!(IPC_MASK, 0x400);
        let mut b = out;
        b[8..10].copy_from_slice(&2u16.to_le_bytes());
        b[10..12].fill(0);
        b[20..36].fill(0);
        b[20..32].copy_from_slice(b"slave-kernel");
        b[36..40].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(Snapshot::parse(&b).unwrap().unwrap().slave_kernel, Some(2));
        b[8] = 1;
        assert_eq!(Snapshot::parse(&b), Err(Error::Format));
        b[8] = 2;
        b[4] = 0;
        assert_eq!(Snapshot::parse(&b), Ok(None));
        assert_eq!(Snapshot::parse(&b[..339]), Err(Error::Range));
    }
    #[test]
    fn peer_ready_before_actual_auth_never_qualifies() {
        let mut r = unsafe { Receiver::before_auth(1, None) }.unwrap();
        assert_eq!(r.observe(1, Some(peer(2, 0)), 0), Err(Error::State));
        assert!(!r.qualified_ready());
        unsafe { r.authenticated(1) }.unwrap();
        assert!(r.observe(1, Some(peer(2, 0)), 0).unwrap().qualified);
        assert!(r.qualified_ready());
        assert!(unsafe { r.authenticated(1) }.is_err());
    }
    #[test]
    fn inherited_ready_not_fresh_new_restart_is_required() {
        let mut r = unsafe { Receiver::before_auth(4, Some(peer(2, 0))) }.unwrap();
        unsafe { r.authenticated(4) }.unwrap();
        assert!(!r.observe(4, Some(peer(2, 0)), 0).unwrap().qualified);
        assert!(!r.qualified_ready());
        let e = r.observe(4, Some(peer(2, 1)), 0).unwrap();
        assert!(e.qualified);
        assert_eq!(e.ack_flags, Some(2));
        assert!(r.qualified_ready());
    }
    #[test]
    fn source_publication_reset_and_fatal_are_sticky() {
        let mut r = unsafe { Receiver::before_auth(1, Some(peer(2, 0))) }.unwrap();
        unsafe { r.authenticated(1) }.unwrap();
        r.observe(1, None, 0).unwrap();
        assert!(r.observe(1, Some(peer(2, 0)), 0).unwrap().qualified);
        let e = r.observe(1, Some(peer(2, 1)), 0).unwrap();
        assert!(e.restart);
        assert!(r.observe(1, Some(peer(2, 1)), 0).is_err());
        let mut r = unsafe { Receiver::before_auth(2, Some(peer(2, 0))) }.unwrap();
        unsafe { r.authenticated(2) }.unwrap();
        assert_eq!(r.observe(2, Some(peer(1, 0)), 0), Err(Error::Uncertain));
        assert!(r.observe(2, Some(peer(2, 1)), 0).is_err());
    }
    #[test]
    fn features_negotiate_to_the_common_subset_once() {
        let out = outbound_image();
        assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()), OUTBOUND_WORD);
        assert_eq!(negotiated_word(OUTBOUND_WORD, &peer(0, 0)), None);
        let plain = Snapshot { features: 0, ..peer(0, 0) };
        assert_eq!(negotiated_word(OUTBOUND_WORD, &plain), Some(1));
        assert_eq!(negotiated_word(1, &plain), None);
        // Features never grow back after narrowing, and unknown peer bits are ignored.
        assert_eq!(negotiated_word(1, &Snapshot { features: 0xff_ffff, ..peer(0, 0) }), None);
        assert_eq!(negotiated_word(OUTBOUND_WORD, &Snapshot { features: 0xfe, ..peer(0, 0) }), Some(1));
        assert_eq!(READY | FATAL, 3);
    }
    #[test]
    fn wrong_epoch_cannot_auth_or_observe() {
        assert!(unsafe { Receiver::before_auth(0, None) }.is_err());
        let mut r = unsafe { Receiver::before_auth(1, None) }.unwrap();
        assert_eq!(unsafe { r.authenticated(2) }, Err(Error::Epoch));
        unsafe { r.authenticated(1) }.unwrap();
        assert_eq!(r.observe(2, Some(peer(2, 0)), 0), Err(Error::Epoch));
        assert!(!r.qualified_ready());
    }
}
