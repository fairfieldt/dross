use deck_hdacheck::*;

#[derive(Clone)]
struct Fake {
    cfg: [u8; 256],
    bar: [u8; BAR_BYTES],
    mapped: bool,
    reads: Vec<(usize, u8)>,
    observed: Vec<(Register, u32)>,
    clock: u64,
    step: u64,
    d3_after: Option<usize>,
    reset_after: Option<usize>,
    fail_at: Option<usize>,
}
fn get(bytes: &[u8], at: usize, width: u8) -> u32 {
    (0..width as usize)
        .map(|i| (bytes[at + i] as u32) << (i * 8))
        .sum()
}
fn put(bytes: &mut [u8], at: usize, width: u8, value: u32) {
    for i in 0..width as usize {
        bytes[at + i] = (value >> (i * 8)) as u8;
    }
}
fn identity() -> Inventory {
    Inventory {
        bdf: BDF,
        vendor: 0x1002,
        device: 0x1640,
        class: 0x040300,
        bar_base: 0x803c0000,
        bar_size: BAR_BYTES as u64,
        bar_flags: 0,
    }
}
impl Fake {
    fn new() -> Self {
        let mut cfg = *include_bytes!("data/stock0401-config.bin");
        // Stock fixture was runtime D3; D0 is a deliberate test input, not native evidence.
        put(&mut cfg, 0x54, 2, 0);
        let mut bar = [0; BAR_BYTES];
        put(&mut bar, 0, 2, 0x1101); // one input, one output; 64-bit capable
        put(&mut bar, 2, 2, 0x0100);
        Self {
            cfg,
            bar,
            mapped: false,
            reads: vec![],
            observed: vec![],
            clock: 0,
            step: 0,
            d3_after: None,
            reset_after: None,
            fail_at: None,
        }
    }
    fn active() -> Self {
        let mut f = Self::new();
        put(&mut f.bar, 8, 4, 1);
        f
    }
}
impl Reader for Fake {
    fn config(&mut self, at: u16, width: u8) -> Result<u32> {
        if self.d3_after.is_some_and(|n| self.reads.len() >= n) && at == 0x54 {
            return Ok(3);
        }
        Ok(get(&self.cfg, at as usize, width))
    }
    fn map_read_only(&mut self, base: u64, size: usize) -> Result<()> {
        assert_eq!(base, 0x803c0000);
        assert_eq!(size, BAR_BYTES);
        assert_eq!(get(&self.cfg, 0x54, 2) & 3, 0);
        assert_ne!(get(&self.cfg, 4, 2) & 2, 0);
        self.mapped = true;
        Ok(())
    }
    fn mmio(&mut self, at: usize, width: u8) -> Result<u32> {
        assert!(self.mapped);
        if self.fail_at == Some(at) {
            return Err(Error::Transport);
        }
        if self.reset_after.is_some_and(|n| self.reads.len() >= n) {
            put(&mut self.bar, 8, 4, 0);
        }
        self.reads.push((at, width));
        Ok(get(&self.bar, at, width))
    }
    fn now_us(&mut self) -> u64 {
        let now = self.clock;
        self.clock += self.step;
        now
    }
    fn observed(&mut self, r: Register, v: u32) {
        self.observed.push((r, v));
    }
}
#[test]
fn captured_stock_d3_refuses_before_mapping() {
    let mut f = Fake::new();
    f.cfg = *include_bytes!("data/stock0401-config.bin");
    assert_eq!(snapshot(&mut f, identity()), Err(Error::PowerState));
    assert!(!f.mapped);
    assert!(f.reads.is_empty());
}
#[test]
fn decode_off_refuses_before_mapping() {
    let mut f = Fake::new();
    put(&mut f.cfg, 4, 2, 4);
    assert_eq!(snapshot(&mut f, identity()), Err(Error::MemoryDecodeOff));
    assert!(!f.mapped);
}
#[test]
fn reset_reads_only_persistent_registers_and_rechecks_gctl() {
    let mut f = Fake::new();
    put(&mut f.bar, 0xc, 2, 0x40);
    put(&mut f.bar, 0xe, 2, 0x10);
    // These deliberately poisonous defaults must never be consulted under reset.
    put(&mut f.bar, 0, 2, 0xffff);
    put(&mut f.bar, 0x14, 2, 0x100);
    let r = snapshot(&mut f, identity()).unwrap();
    assert_eq!(r.active, None);
    assert_eq!((r.wakeen, r.statests), (0x40, 0x10));
    assert_eq!(f.reads, vec![(8, 4), (0xc, 2), (0xe, 2), (8, 4)]);
}
#[test]
fn active_reads_all_24bit_controls_without_status() {
    let mut f = Fake::active();
    put(&mut f.bar, 0x80, 4, 0xffabcdef);
    put(&mut f.bar, 0xa0, 4, 0xfe123456);
    let r = snapshot(&mut f, identity()).unwrap().active.unwrap();
    assert_eq!(r.stream_count, 2);
    assert_eq!(&r.stream_controls[..2], &[0xabcdef, 0x123456]);
    assert_eq!(f.reads[0], (8, 4));
    assert!(f.reads.contains(&(0x80, 2)));
    assert!(f.reads.contains(&(0x82, 1)));
    assert!(!f.reads.iter().any(|(at, _)| *at == 0x83 || *at == 0xa3));
}
#[test]
fn exact_thirty_stream_bound() {
    let mut f = Fake::active();
    put(&mut f.bar, 0, 2, 0xff01);
    let r = snapshot(&mut f, identity()).unwrap().active.unwrap();
    assert_eq!(r.stream_count, 30);
    assert!(f.reads.contains(&(0x80 + 29 * 0x20 + 2, 1)));
    assert!(!f.reads.iter().any(|(at, _)| *at >= 0x80 + 30 * 0x20));
}
#[test]
fn invalid_stream_encodings_refuse_before_descriptors() {
    for gcap in [0x00f9, 0x1107, 0x11f1, 0x0001] {
        let mut f = Fake::active();
        put(&mut f.bar, 0, 2, gcap);
        assert_eq!(snapshot(&mut f, identity()), Err(Error::StreamCount));
        assert!(!f.reads.iter().any(|(at, _)| *at >= 0x80));
    }
}
#[test]
fn d3_change_stops_before_next_mmio() {
    let mut f = Fake::active();
    f.d3_after = Some(1);
    assert_eq!(snapshot(&mut f, identity()), Err(Error::PowerState));
    assert_eq!(f.reads, vec![(8, 4)]);
}
#[test]
fn reset_change_refuses_mixed_snapshot() {
    let mut f = Fake::active();
    f.reset_after = Some(3);
    assert_eq!(snapshot(&mut f, identity()), Err(Error::Changed));
}
#[test]
fn auxiliary_engines_not_followed_or_claimed_quiet() {
    let mut f = Fake::active();
    put(&mut f.bar, 0x14, 2, 0x700);
    assert_eq!(snapshot(&mut f, identity()), Err(Error::AuxiliaryEngines));
    assert!(f.observed.contains(&(Register::CapabilitiesHead, 0x700)));
    assert!(!f.reads.iter().any(|(at, _)| *at >= 0x700));
}
#[test]
fn deadline_refuses_no_mapping_or_mmio() {
    let mut f = Fake::active();
    f.step = BUDGET_US;
    assert_eq!(snapshot(&mut f, identity()), Err(Error::Timeout));
    assert!(!f.mapped);
    assert!(f.reads.is_empty());
}
#[test]
fn transport_failure_preserves_partial_observations() {
    let mut f = Fake::active();
    f.fail_at = Some(0x5c);
    assert_eq!(snapshot(&mut f, identity()), Err(Error::Transport));
    assert!(f.mapped);
    assert!(f.observed.contains(&(Register::Gctl, 1)));
    assert!(f.observed.contains(&(Register::Corbctl, 0)));
}
#[test]
fn exact_identity_bar_revision_and_subsystem_required() {
    for (at, width, value) in [
        (8, 4, 0x04030001),
        (0x2c, 4, 0),
        (0xe, 1, 0),
        (0x10, 4, 0x803c0004),
    ] {
        let mut f = Fake::new();
        put(&mut f.cfg, at, width, value);
        assert!(snapshot(&mut f, identity()).is_err());
        assert!(!f.mapped);
    }
    for flags in [1, 2, 4] {
        let mut f = Fake::new();
        let mut id = identity();
        id.bar_flags = flags;
        assert_eq!(snapshot(&mut f, id), Err(Error::Bar));
        assert!(!f.mapped);
    }
}
#[test]
fn malformed_caps_overlap_cycle_version_and_unknown_refuse() {
    for (at, width, value) in [
        (0x49, 1, 0x4c),
        (0x49, 1, 0x48),
        (0x49, 1, 0x51),
        (0x66, 2, 0x11),
        (0x48, 1, 0x11),
        (0xa2, 2, 0x0181),
    ] {
        let mut f = Fake::new();
        put(&mut f.cfg, at, width, value);
        assert_eq!(snapshot(&mut f, identity()), Err(Error::Capabilities));
        assert!(!f.mapped);
    }
}
#[test]
fn unsupported_hda_version_refuses_before_dma_controls() {
    let mut f = Fake::active();
    put(&mut f.bar, 2, 2, 0x0200);
    assert_eq!(snapshot(&mut f, identity()), Err(Error::Version));
    assert!(!f.reads.iter().any(|(at, _)| *at == 0x4c));
}
