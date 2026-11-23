//! The real qcom-geni engine and the MAX98927 tone set-up through the kernel's
//! GENI4 fence, against a GENI + MAX98927 register model; and the TFA9894
//! identity read and bypass start-up through its own fence, against a
//! TFA9894 register model at 0x34. tone-1 (results/
//! oneplus-6/port-20261111/tone-1) refused the amplifier set-up before any I2C
//! transfer; these cases cover every register access of that path.
use qcom_audio::{max98927, speaker_bus::{Amp, Fence}, tfa9894};
use qcom_geni::{Registers, Result as GeniResult, i2c};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

/// GENI SE registers plus a MAX98927 at 0x3a behind them.
#[derive(Default)]
struct Model {
    se: BTreeMap<u32, u32>,
    amp: BTreeMap<u16, u8>,
    pointer: u16,
    pending: Vec<u8>,
    remaining: usize,
    rx: VecDeque<u32>,
    time: u64,
    refused: Vec<(u32, u32)>,
    writes: Vec<(u32, u32)>,
    /// NACK the next command, as the amplifier did on tone-2.
    nack_next: bool,
    /// A TFA9894's 16-bit registers, answering at 0x34 instead of the MAX98927.
    tfa: BTreeMap<u8, u16>,
    /// Every value written to the TFA9894, in order.
    tfa_writes: Vec<(u8, u16)>,
}
/// TFA9894 values after reset, as far as the start-up reads them: the
/// POR values tfa9894_specific's comments give, the revision and a key.
fn tfa_por() -> BTreeMap<u8, u16> {
    BTreeMap::from([
        (0x00, 0x8245),
        (0x01, 0x11ca),
        (0x02, 0x55c8),
        (0x03, 0x1a94),
        (0x57, 0x0366),
        (0x72, 0x44e8),
        (0xfb, 0x1234),
    ])
}
impl Model {
    /// SE4 as it may be found: I2C firmware, 16-deep 32-bit FIFOs, idle.
    fn se4(dma: u32, gsi: u32) -> Self {
        let mut m = Model::default();
        m.se.insert(0x68, 3 << 8);
        m.se.insert(0xe24, 32 << 24 | 16 << 16);
        m.se.insert(0xe28, 32 << 24 | 16 << 16);
        m.se.insert(0x258, dma);
        m.se.insert(0xe18, gsi);
        m.amp.insert(0x1ff, 0x43);
        m
    }
    fn write(&mut self, o: u32, v: u32) {
        self.writes.push((o, v));
        self.se.insert(o, v);
        match o {
            0x618 => {
                let old = self.se.get(&0x610).copied().unwrap_or(0);
                self.se.insert(0x610, old & !v);
            }
            0x600 if self.nack_next => {
                self.nack_next = false;
                self.se.insert(0x610, 1 << 10 | 1);
                self.se.insert(0x40, 0);
            }
            0x604 if v == 2 => {
                self.se.insert(0x610, 1 << 5);
                self.se.insert(0x40, 0);
            }
            0x600 => {
                let write = v >> 27 == 1;
                self.remaining = self.se.get(&if write { 0x26c } else { 0x270 }).copied().unwrap_or(0) as usize;
                self.pending.clear();
                if write {
                    self.se.insert(0x40, 1);
                    self.se.insert(0x610, 1 << 30);
                } else if (v >> 9) & 0x7f == u32::from(tfa9894::ADDRESS) {
                    let [hi, lo] = self.tfa.get(&(self.pointer as u8)).copied().unwrap_or(0).to_be_bytes();
                    self.rx.push_back(u32::from_le_bytes([hi, lo, 0, 0]));
                    self.se.insert(0x804, 1 | 1 << 31 | 2 << 28);
                    self.se.insert(0x610, 1 << 27 | 1);
                    self.se.insert(0x40, 0);
                } else {
                    let value = *self.amp.get(&self.pointer).unwrap_or(&0);
                    self.rx.push_back(u32::from(value));
                    self.se.insert(0x804, 1 | 1 << 31 | 1 << 28);
                    self.se.insert(0x610, 1 << 27 | 1);
                    self.se.insert(0x40, 0);
                }
            }
            0x700 => {
                for b in v.to_le_bytes().into_iter().take(self.remaining.min(4)) {
                    self.pending.push(b);
                }
                self.remaining = self.remaining.saturating_sub(4);
                if self.remaining == 0 {
                    let p = &self.pending;
                    let register = u16::from_be_bytes([p[0], *p.get(1).unwrap_or(&0)]);
                    let tfa = (self.se[&0x600] >> 9) & 0x7f == u32::from(tfa9894::ADDRESS);
                    match p.len() {
                        3 if tfa => {
                            let (r, v) = (p[0], u16::from_be_bytes([p[1], p[2]]));
                            self.tfa_writes.push((r, v));
                            if (r, v) == tfa9894::I2C_RESET {
                                self.tfa = tfa_por();
                            } else {
                                self.tfa.insert(r, v);
                            }
                            // Out of powerdown, the clocks settle: CLKS (0x10 bit 6).
                            if r == 0x00 && v & 1 == 0 {
                                *self.tfa.entry(0x10).or_default() |= 1 << 6;
                            }
                        }
                        1 => self.pointer = u16::from(p[0]),
                        2 => self.pointer = register,
                        3 => {
                            self.amp.insert(register, p[2]);
                        }
                        _ => panic!("unexpected length"),
                    }
                    let held = self.se[&0x600] & 4 != 0;
                    self.se.insert(0x40, u32::from(held));
                    self.se.insert(0x610, 1);
                }
            }
            _ => {}
        }
    }
}
/// The kernel's register adapter, minus MMIO: the fence decides every access.
struct Fenced {
    model: Rc<RefCell<Model>>,
    fence: RefCell<Fence>,
}
impl Registers for Fenced {
    fn read32(&self, o: u32) -> GeniResult<u32> {
        if !qcom_audio::speaker_bus::read_allowed(o) {
            self.model.borrow_mut().refused.push((o, 0));
            return Err(qcom_geni::Error::Mapping);
        }
        let mut m = self.model.borrow_mut();
        let v = match o {
            0x780 => m.rx.pop_front().unwrap_or(0),
            0x804 if m.rx.is_empty() => 0,
            _ => m.se.get(&o).copied().unwrap_or(0),
        };
        self.fence.borrow_mut().read(o, v);
        Ok(v)
    }
    fn write32(&mut self, o: u32, v: u32) -> GeniResult<()> {
        if !self.fence.borrow_mut().write(o, v) {
            self.model.borrow_mut().refused.push((o, v));
            return Err(qcom_geni::Error::Mapping);
        }
        self.model.borrow_mut().write(o, v);
        Ok(())
    }
    fn now_us(&self) -> u64 {
        self.model.borrow().time
    }
    fn pause(&mut self) {
        self.model.borrow_mut().time += 10;
    }
}
fn fenced(m: &Rc<RefCell<Model>>) -> Fenced {
    Fenced { model: m.clone(), fence: RefCell::new(Fence::default()) }
}
fn fenced_tfa(m: &Rc<RefCell<Model>>) -> Fenced {
    Fenced { model: m.clone(), fence: RefCell::new(Fence::new(Amp::Tfa9894)) }
}

fn tfa_bus(m: &Rc<RefCell<Model>>) -> i2c::ControllerState {
    i2c::select_fifo_mode(&mut fenced_tfa(m)).unwrap();
    i2c::Controller::attach_powered(fenced_tfa(m), 19_200_000).unwrap().into_parts().1
}
#[test]
fn tfa9894_bypass_start_up_passes_its_fence_with_boost_off_and_the_stock_gain() {
    let m = Rc::new(RefCell::new(Model::se4(1, 0xf)));
    m.borrow_mut().tfa = tfa_por();
    let mut state = tfa_bus(&m);
    assert_eq!(tfa9894::prepare_bypass(&mut state.with_io(fenced_tfa(&m))), Ok(0x1a94));
    {
        let m = m.borrow();
        assert!(m.refused.is_empty(), "fence refused {:x?}", m.refused);
        let control = m.tfa[&0x00];
        assert_eq!((tfa9894::PWDN.get(control), tfa9894::AMPE.get(control), tfa9894::DCA.get(control)), (1, 0, 0));
        assert_eq!(tfa9894::TDMSPKG.get(m.tfa[&0x57]), 4);
        // The stock order: I2C reset first, then the keys, then the table.
        let w = &m.tfa_writes;
        assert_eq!(w[0], tfa9894::I2C_RESET);
        let key = w.iter().position(|x| *x == tfa9894::KEY).unwrap();
        assert_eq!(w[key + 1], (0xa0, 0x1234 ^ 0x5a));
        assert_eq!(&w[key + 2..key + 17], &tfa9894::INIT_1A94[..]);
    }
    // The tone's amp-on step: out of powerdown, clocks stable, amplifier on.
    let running = tfa9894::enable(&mut state.with_io(fenced_tfa(&m))).unwrap();
    assert_eq!(running.clock_polls, 1);
    assert_eq!(tfa9894::AMPE.get(m.borrow().tfa[&0x00]), 1);
    tfa9894::disable(&mut state.with_io(fenced_tfa(&m))).unwrap();
    let m = m.borrow();
    assert!(m.refused.is_empty(), "fence refused {:x?}", m.refused);
    let control = m.tfa[&0x00];
    assert_eq!((tfa9894::PWDN.get(control), tfa9894::AMPE.get(control)), (1, 0));
    // DCA (boost) and CFE never written as 1 after the table.
    let table_end = m.tfa_writes.iter().position(|w| *w == (0x82, 0x0104)).unwrap();
    for (r, v) in &m.tfa_writes[table_end..] {
        if *r == 0x00 {
            assert_eq!((tfa9894::DCA.get(*v), tfa9894::CFE.get(*v)), (0, 0), "{v:#06x}");
        }
        if *r == 0x57 {
            assert_eq!(tfa9894::TDMSPKG.get(*v), 4);
        }
    }
}
#[test]
fn tfa9894_bypass_start_up_refuses_another_revision_before_any_write() {
    let m = Rc::new(RefCell::new(Model::se4(0, 0)));
    m.borrow_mut().tfa = tfa_por();
    m.borrow_mut().tfa.insert(0x03, 0x2a94);
    let mut state = tfa_bus(&m);
    assert_eq!(tfa9894::prepare_bypass(&mut state.with_io(fenced_tfa(&m))), Err(qcom_audio::Error::Unsupported));
    assert!(m.borrow().tfa_writes.is_empty());
}
#[test]
fn tfa9894_shadow_refuses_boost_gain_coolflux_and_unseen_registers() {
    use tfa9894::{Field, Shadow};
    let mut s = Shadow::default();
    assert!(!s.write_allowed(0x00, 0xa244), "no change before the register was read");
    s.seen(0x00, 0xa245);
    assert!(s.write_allowed(0x00, 0xa244), "PWDN 0");
    assert!(s.write_allowed(0x00, 0xa24d), "AMPE 1");
    assert!(!s.write_allowed(0x00, 0xa255), "DCA 1: boost");
    assert!(s.write_allowed(0x00, 0xa241), "CFE 0");
    s.seen(0x00, 0xa240);
    assert!(!s.write_allowed(0x00, 0xa244), "CFE 1");
    // The rev 0x1a94 table's own word is always a write the start-up makes.
    assert!(s.write_allowed(0x00, 0xa245));
    s.seen(0x57, 0x0344);
    assert!(!s.write_allowed(0x57, Field(0x5743).with(0x0344, 5)), "speaker gain 5");
    assert!(!s.write_allowed(0x57, Field(0x5743).with(0x0344, 0)), "speaker gain 0");
    assert!(!s.write_allowed(0x57, 0x0345), "TDMDCG 5");
    s.seen(0xf0, 0);
    assert!(!s.write_allowed(0xf0, 2), "MTPEX");
    assert!(!s.write_allowed(0xa0, 0x1234), "key before 0xFB was read");
    s.seen(0xfb, 0x1234);
    assert!(s.write_allowed(0xa0, 0x1234 ^ 0x5a));
    assert!(!s.write_allowed(0xa0, 0x1234));
    // The I2C reset forgets every value seen.
    s.wrote(0x00, 0x0002);
    assert!(!s.write_allowed(0x00, 0x8244));
}
#[test]
fn tfa9894_revision_read_passes_its_fence() {
    for (dma, gsi) in [(0, 0), (1, 0xf)] {
        let m = Rc::new(RefCell::new(Model::se4(dma, gsi)));
        m.borrow_mut().tfa.insert(tfa9894::REVISION, 0x1a94);
        i2c::select_fifo_mode(&mut fenced_tfa(&m)).unwrap();
        let (_, mut state) = i2c::Controller::attach_powered(fenced_tfa(&m), 19_200_000).unwrap().into_parts();
        let revision = tfa9894::revision(&mut state.with_io(fenced_tfa(&m))).unwrap();
        assert_eq!(revision, 0x1a94);
        assert!(tfa9894::is_tfa9894(revision));
        let m = m.borrow();
        assert!(m.refused.is_empty(), "fence refused {:x?}", m.refused);
        // One pointer write held, then one 2-byte read, both at 0x34.
        let commands: Vec<u32> = m.writes.iter().filter(|w| w.0 == 0x600).map(|w| w.1).collect();
        assert_eq!(commands, [0x08006804, 0x10006800]);
    }
}
#[test]
fn the_tfa9894_fence_refuses_writes_other_registers_and_the_max98927() {
    let mut f = Fence::new(Amp::Tfa9894);
    assert!(!f.write(0x26c, 2), "no 2-byte transfers");
    assert!(f.write(0x26c, 3));
    assert!(!f.write(0x700, u32::from_le_bytes([0x00, 0xa2, 0x55, 0])), "a write to a register never read");
    assert!(f.write(0x26c, 1));
    assert!(!f.write(0x700, u32::from_le_bytes([0xf0, 0, 0, 0])), "MTP register pointer");
    assert!(!f.write(0x700, u32::from_le_bytes([0x03, 0x12, 0, 0])), "a pointer with a value byte");
    assert!(f.write(0x700, u32::from_le_bytes([0x03, 0, 0, 0])));
    assert!(!f.write(0x600, 0x08006800), "pointer without the stop held");
    assert!(!f.write(0x600, 0x08007404), "the MAX98927's address");
    assert!(f.write(0x600, 0x08006804));
    assert!(!f.write(0x270, 1));
    assert!(f.write(0x270, 2));
    assert!(f.write(0x600, 0x10006800));
    // And the MAX98927 fence still refuses the TFA9894's address.
    let mut f = Fence::default();
    assert!(f.write(0x26c, 2));
    assert!(!f.write(0x600, 0x08006804));
}

#[test]
fn whole_amplifier_path_passes_the_fence_with_leftover_dma_and_gsi_settings() {
    for (dma, gsi) in [(0, 0), (1, 0), (0, 0xf), (0x3, 0x7)] {
        let m = Rc::new(RefCell::new(Model::se4(dma, gsi)));
        let mut io = fenced(&m);
        let inventory = i2c::select_fifo_mode(&mut io).unwrap();
        assert_eq!((inventory.protocol, inventory.tx_depth, inventory.rx_depth), (3, 16, 16));
        let controller = i2c::Controller::attach_powered(fenced(&m), 19_200_000).unwrap();
        let (_, mut state) = controller.into_parts();
        assert_eq!(max98927::prepare_tone(&mut state.with_io(fenced(&m))), Ok(0x43));
        max98927::enable(&mut state.with_io(fenced(&m))).unwrap();
        assert_eq!((m.borrow().amp[&0x3a], m.borrow().amp[&0xff]), (1, 1));
        max98927::disable(&mut state.with_io(fenced(&m))).unwrap();
        let m = m.borrow();
        assert!(m.refused.is_empty(), "fence refused {:x?}", m.refused);
        assert_eq!((m.amp[&0x3a], m.amp[&0xff], m.amp[&0x3c], m.amp[&0x36]), (0, 0, 1, 0x38));
        assert_eq!(m.se[&0x258] & 1, 0);
        assert_eq!(m.se[&0xe18], 0);
    }
}
#[test]
fn without_fifo_mode_selection_a_leftover_dma_setting_refuses_attach() {
    // tone-1's image attached straight away; an engine refusal like this one
    // (Unsupported, no writes) was reported as a bare AccessDenied.
    let m = Rc::new(RefCell::new(Model::se4(1, 0)));
    assert_eq!(i2c::Controller::attach_powered(fenced(&m), 19_200_000).err(), Some(qcom_geni::Error::Unsupported));
    assert!(m.borrow().writes.is_empty());
}
#[test]
fn the_fence_refuses_dma_mode_set_gsi_events_and_other_writes() {
    let mut f = Fence::default();
    assert!(!f.write(0x258, 0), "no DMA mode write before its value was read");
    f.read(0x258, 0x5);
    assert!(!f.write(0x258, 0x5 | 1));
    assert!(!f.write(0x258, 0));
    assert!(f.write(0x258, 0x4));
    assert!(!f.write(0xe18, 1));
    assert!(f.write(0xe18, 0));
    assert!(!f.write(0x600, 0x08007400), "no command before its length");
    assert!(f.write(0x26c, 3));
    assert!(!f.write(0x700, u32::from_le_bytes([0, 0x3c, 0x05, 0])), "speaker gain +15 dB");
    assert!(f.write(0x700, u32::from_le_bytes([0, 0x3c, 0x01, 0])));
    assert!(!f.write(0x600, 0x08007600), "other slave address");
}
#[test]
fn after_a_nack_the_engine_recovers_and_the_disable_goes_through_the_fence() {
    let m = Rc::new(RefCell::new(Model::se4(1, 0xf)));
    i2c::select_fifo_mode(&mut fenced(&m)).unwrap();
    let (_, mut state) = i2c::Controller::attach_powered(fenced(&m), 19_200_000).unwrap().into_parts();
    max98927::prepare_tone(&mut state.with_io(fenced(&m))).unwrap();
    max98927::enable(&mut state.with_io(fenced(&m))).unwrap();
    // The verification read is NACKed: the engine poisons itself.
    m.borrow_mut().nack_next = true;
    let mut traced = max98927::Traced::new(state.with_io(fenced(&m)));
    assert_eq!(max98927::enabled(&mut traced), Err(qcom_audio::Error::Transport(qcom_geni::Error::Nack)));
    assert_eq!(traced.last, Some(max98927::Access::Read(0xff)));
    drop(traced);
    assert_eq!(max98927::disable(&mut state.with_io(fenced(&m))), Err(qcom_audio::Error::Transport(qcom_geni::Error::Poisoned)));
    // Linux-style recovery, then the one retry turns the amplifier off.
    state.with_io(fenced(&m)).recover().unwrap();
    max98927::disable(&mut state.with_io(fenced(&m))).unwrap();
    let m = m.borrow();
    assert!(m.refused.is_empty(), "fence refused {:x?}", m.refused);
    assert_eq!((m.amp[&0x3a], m.amp[&0xff]), (0, 0));
}

#[test]
fn owner_sequences_both_codec_models_through_the_fenced_geni_bus() {
    use qcom_audio::codec::{Codec, Cutoff};

    #[derive(Default)]
    struct Reset {
        asserted: bool,
        expired: bool,
        settle_us: u64,
    }
    impl Cutoff for Reset {
        fn armed(&self) -> qcom_audio::Result<()> {
            if self.asserted || self.expired { Err(qcom_audio::Error::Timeout) } else { Ok(()) }
        }
        fn reset(&mut self) -> qcom_audio::Result<()> {
            self.asserted = true;
            Ok(())
        }
        fn settle(&mut self, wait_us: u64) -> qcom_audio::Result<()> {
            self.settle_us += wait_us;
            self.armed()
        }
    }

    for amp in [Amp::Max98927, Amp::Tfa9894] {
        for expire in [false, true] {
            let model = Rc::new(RefCell::new(Model::se4(1, 0xf)));
            model.borrow_mut().tfa = tfa_por();
            let io = || match amp {
                Amp::Max98927 => fenced(&model),
                Amp::Tfa9894 => fenced_tfa(&model),
            };
            i2c::select_fifo_mode(&mut io()).unwrap();
            let (_, mut state) = i2c::Controller::attach_powered(io(), 19_200_000).unwrap().into_parts();
            let mut codec = Codec::new(amp);
            let mut reset = Reset::default();
            let expected = if amp == Amp::Max98927 { 0x43 } else { 0x1a94 };
            assert_eq!(codec.prepare(&mut state.with_io(io()), &mut reset), Ok(expected));
            let before = model.borrow().writes.len();
            reset.expired = expire;
            let enabled = codec.enable(&mut state.with_io(io()), &mut reset);
            if expire {
                assert_eq!(enabled, Err(qcom_audio::Error::Timeout));
                assert_eq!(model.borrow().writes.len(), before);
                assert!(reset.asserted);
            } else {
                assert_eq!(enabled, Ok(()));
                assert_eq!(reset.settle_us, if amp == Amp::Max98927 { 10_000 } else { 0 });
                // Simulate a dead I2C controller during shutdown. Physical
                // reset must still take effect through the separate cutoff.
                model.borrow_mut().nack_next = true;
                assert!(codec.stop(&mut state.with_io(io()), &mut reset).is_err());
                assert!(reset.asserted);
            }
            assert!(model.borrow().refused.is_empty());
        }
    }
}
