use crate::{
    afe::{self, I2sConfig},
    apr::{self, Transport},
    max98927::{self, Amplifier},
    *,
};
#[cfg(feature = "headset-capture")]
use crate::afe::SlimbusConfig;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};
#[derive(Default)]
struct Wire {
    now: Cell<u64>,
    sent: RefCell<Vec<Vec<u8>>>,
    rx: RefCell<VecDeque<Vec<u8>>>,
    send_error: Cell<bool>,
}
#[derive(Clone)]
struct Link(Rc<Wire>);
impl Transport for Link {
    fn now_us(&self) -> u64 {
        self.0.now.get()
    }
    fn send(&mut self, p: &[u8], _: u64) -> Result<()> {
        self.0.sent.borrow_mut().push(p.to_vec());
        if self.0.send_error.get() { Err(Error::Timeout) } else { Ok(()) }
    }
    fn receive(&mut self, p: &mut [u8], _: u64) -> Result<Option<usize>> {
        match self.0.rx.borrow_mut().pop_front() {
            None => Ok(None),
            Some(x) => {
                p[..x.len()].copy_from_slice(&x);
                Ok(Some(x.len()))
            }
        }
    }
}
fn endpoint(w: Rc<Wire>) -> apr::Endpoint<Link, ()> {
    unsafe { apr::Endpoint::from_qualified_channel(Link(w), ()) }
}
fn config() -> I2sConfig {
    I2sConfig { rate: 48000, bits: 16, data_line: 1, stereo: true, internal_ws: true }
}
fn reply(token: u32, command: u32, status: u32) -> Vec<u8> {
    let mut p = vec![0; 28];
    apr::Header::encode_command(apr::BASIC_RESULT, token, 28, &mut p).unwrap();
    p[1] = 1;
    p[5] = 4;
    p[9] = 5;
    p[20..24].copy_from_slice(&command.to_le_bytes());
    p[24..28].copy_from_slice(&status.to_le_bytes());
    p
}
#[test]
fn afe_wire_is_exact_inband_no_addresses() {
    let b = config().encode(0x1006).unwrap();
    assert_eq!(&b[..4], &[6, 16, 32, 0]);
    assert_eq!(&b[4..16], &[0; 12]);
    assert_eq!(&b[16..28], &[12, 2, 1, 0, 13, 2, 1, 0, 20, 0, 0, 0]);
    assert_eq!(&b[28..], &[1, 0, 0, 0, 16, 0, 1, 0, 1, 0, 1, 0, 128, 187, 0, 0, 0, 0, 0, 0]);
    for port in [0, 0x4000, 0x1000] {
        assert_eq!(config().encode(port), Err(Error::Unsupported));
    }
    let mut bad = config();
    bad.bits = 32;
    assert_eq!(bad.encode(0x1006), Err(Error::Unsupported));
}
#[test]
fn strict_apr_header_bounds_and_reserved_bits() {
    let mut p = reply(1, afe::SET_PARAM_V2, 0);
    let h = apr::Header::parse(&p).unwrap();
    assert_eq!(h.message_type, 1);
    for n in 0..20 {
        assert_eq!(apr::Header::parse(&p[..n]), Err(Error::Malformed));
    }
    // Version 1 is accepted (Linux/R11: ver <= APR_PKT_VER + 1); 2 is not.
    p[0] |= 1;
    assert_eq!(apr::Header::parse(&p).unwrap().version, 1);
    p[0] ^= 3;
    assert_eq!(apr::Header::parse(&p), Err(Error::Malformed));
    p[0] &= !2;
    // Header length: under 5 words, or longer than the packet, is refused.
    for (field, ok) in [(0x40u8, false), (0x60, true), (0xf0, false), (0x00, false)] {
        p[0] = field;
        assert_eq!(apr::Header::parse(&p).is_ok(), ok, "{field:#x}");
    }
    p[0] = 0x50;
    p[1] |= 4;
    assert_eq!(apr::Header::parse(&p), Err(Error::Malformed));
    p[1] &= !4;
    p[2] = 29;
    assert_eq!(apr::Header::parse(&p), Err(Error::Malformed));
}
#[test]
fn matching_ack_is_required_and_no_start_exists() {
    let w = Rc::new(Wire::default());
    let mut p = afe::Port::new(endpoint(w.clone()), 0x1006).unwrap();
    assert_eq!(p.start_playback(), Err(Error::Unsupported));
    p.configure(config()).unwrap();
    assert_eq!(p.state(), afe::State::Configuring);
    assert_eq!(p.configure(config()), Err(Error::Busy));
    assert!(!p.poll().unwrap());
    assert_eq!(w.sent.borrow()[0].len(), 68);
    assert_eq!(&w.sent.borrow()[0][..12], &[0x50, 2, 68, 0, 4, 5, 0, 0, 4, 4, 0, 0]);
    w.rx.borrow_mut().push_back(reply(1, afe::SET_PARAM_V2, 0));
    assert!(p.poll().unwrap());
    assert_eq!(p.state(), afe::State::Configured);
    p.stop().unwrap();
    assert_eq!(&w.sent.borrow()[1][20..], &[6, 16, 0, 0]);
    w.rx.borrow_mut().push_back(reply(2, 0x100e6, 0));
    assert!(p.poll().unwrap());
    assert_eq!(p.state(), afe::State::Stopped);
}
#[test]
fn accepted_is_not_success_and_dsp_nack_never_configures() {
    let w = Rc::new(Wire::default());
    let mut p = afe::Port::new(endpoint(w.clone()), 0x1006).unwrap();
    p.configure(config()).unwrap();
    let mut a = reply(1, afe::SET_PARAM_V2, 0);
    a[16..20].copy_from_slice(&0x100beu32.to_le_bytes());
    w.rx.borrow_mut().push_back(a);
    assert!(!p.poll().unwrap());
    assert_eq!(p.state(), afe::State::Configuring);
    w.rx.borrow_mut().push_back(reply(1, afe::SET_PARAM_V2, 7));
    assert_eq!(p.poll(), Err(Error::Dsp(7)));
    assert_eq!(p.state(), afe::State::Uncertain);
}
#[test]
fn stale_token_opcode_and_wrong_domain_poison() {
    for change in [0, 1, 2, 3] {
        let w = Rc::new(Wire::default());
        let mut p = afe::Port::new(endpoint(w.clone()), 0x1006).unwrap();
        p.configure(config()).unwrap();
        let mut a = reply(1, afe::SET_PARAM_V2, 0);
        match change {
            0 => a[12] = 2,
            1 => a[20] = 0,
            2 => a[5] = 3,
            _ => a[16..20].copy_from_slice(&0x130d7u32.to_le_bytes()),
        };
        w.rx.borrow_mut().push_back(a);
        assert!(p.poll().is_err());
        assert_eq!(p.state(), afe::State::Uncertain);
        assert_eq!(p.configure(config()), Err(Error::Busy));
        assert_eq!(w.sent.borrow().len(), 1);
    }
}
#[test]
fn finite_timeout_partial_send_and_backwards_time_are_sticky() {
    let w = Rc::new(Wire::default());
    let mut e = endpoint(w.clone());
    e.submit(afe::SET_PARAM_V2, &[], 10).unwrap();
    w.now.set(10);
    assert_eq!(e.poll(), Err(Error::Timeout));
    assert_eq!(e.submit(1, &[], 10), Err(Error::Poisoned));
    let w = Rc::new(Wire::default());
    w.send_error.set(true);
    let mut e = endpoint(w.clone());
    assert_eq!(e.submit(1, &[], 10), Err(Error::Timeout));
    assert!(e.is_poisoned());
    let w = Rc::new(Wire::default());
    w.now.set(100);
    let mut e = endpoint(w.clone());
    w.now.set(99);
    assert_eq!(e.submit(1, &[], 10), Err(Error::Timeout));
    assert!(e.is_poisoned());
}
#[derive(Default)]
struct BusState {
    regs: BTreeMap<u16, u8>,
    writes: Vec<(u16, u8)>,
    reads: Vec<u16>,
    fail_write: bool,
    wrong_readback: bool,
}
#[derive(Clone)]
struct Bus(Rc<RefCell<BusState>>);
impl qcom_geni::I2c for Bus {
    fn write(&mut self, addr: u8, b: &[u8]) -> qcom_geni::Result<()> {
        assert_eq!(addr, 0x3a);
        assert_eq!(b.len(), 3);
        let r = u16::from_be_bytes([b[0], b[1]]);
        let mut s = self.0.borrow_mut();
        s.writes.push((r, b[2]));
        if s.fail_write {
            return Err(qcom_geni::Error::Timeout);
        }
        if !s.wrong_readback {
            s.regs.insert(r, b[2]);
        }
        Ok(())
    }
    fn write_read(&mut self, addr: u8, b: &[u8], v: &mut [u8]) -> qcom_geni::Result<()> {
        assert_eq!(addr, 0x3a);
        assert_eq!(b.len(), 2);
        assert_eq!(v.len(), 1);
        let r = u16::from_be_bytes([b[0], b[1]]);
        let mut s = self.0.borrow_mut();
        s.reads.push(r);
        v[0] = *s.regs.get(&r).unwrap_or(&0);
        Ok(())
    }
}
fn amp() -> (Rc<RefCell<BusState>>, Amplifier<Bus, ()>) {
    let s = Rc::new(RefCell::new(BusState::default()));
    s.borrow_mut().regs.insert(0x1ff, 0x40);
    let a = unsafe { Amplifier::from_powered_geni(Bus(s.clone()), ()) };
    (s, a)
}
#[test]
fn amp_inspection_is_readonly_and_preserves_inherited_active_state() {
    let (s, mut a) = amp();
    s.borrow_mut().regs.insert(0xff, 1);
    let i = a.inspect().unwrap();
    assert_eq!(i.revision, 0x40);
    assert!(i.global_enabled);
    assert!(s.borrow().writes.is_empty());
    assert_eq!(a.configure_muted_48k16(), Err(Error::Active));
    assert!(s.borrow().writes.is_empty());
    assert_eq!(a.state(), max98927::State::Uncertain);
}
#[test]
fn amp_serial_setup_is_muted_and_preserves_unrelated_bits() {
    let (s, mut a) = amp();
    for (r, v) in [(0x20, 3), (0x21, 0xa0), (0x22, 0xb0), (0x23, 0xc0), (0x24, 9)] {
        s.borrow_mut().regs.insert(r, v);
    }
    a.inspect().unwrap();
    a.configure_muted_48k16().unwrap();
    assert_eq!(a.state(), max98927::State::SerialConfiguredMuted);
    assert_eq!(s.borrow().writes, vec![(0x20, 0x43), (0x22, 0xb2), (0x23, 0xc8), (0x24, 0x89)]);
    assert_eq!(a.enable_playback(), Err(Error::Unsupported));
    assert!(!s.borrow().writes.iter().any(|(r, _)| [0xff, 0x3a, 0x100].contains(r)));
}
#[test]
fn amp_partial_write_or_mismatched_readback_retains_uncertainty() {
    for wrong in [false, true] {
        let (s, mut a) = amp();
        a.inspect().unwrap();
        s.borrow_mut().fail_write = !wrong;
        s.borrow_mut().wrong_readback = wrong;
        assert!(a.configure_muted_48k16().is_err());
        assert_eq!(a.state(), max98927::State::Uncertain);
        let writes = s.borrow().writes.len();
        assert_eq!(a.inspect(), Err(Error::Poisoned));
        assert_eq!(s.borrow().writes.len(), writes);
    }
}
#[test]
fn stopped_clock_cannot_allow_unbounded_polling() {
    let w = Rc::new(Wire::default());
    let mut e = endpoint(w);
    e.submit(afe::SET_PARAM_V2, &[], 100_000).unwrap();
    for _ in 0..65_536 {
        assert_eq!(e.poll(), Ok(None));
    }
    assert_eq!(e.poll(), Err(Error::Timeout));
    assert!(e.is_poisoned());
}
#[test]
fn actual_board_rx_uses_sd1_and_stereo_slots_for_one_mono_amp() {
    let c = I2sConfig::oneplus6_speaker_48k16();
    assert_eq!(c.data_line, 2);
    assert!(c.stereo && c.internal_ws);
    assert_eq!(c.rate * 2 * u32::from(c.bits), 1_536_000);
    let b = c.encode(afe::QUATERNARY_MI2S_RX).unwrap();
    assert_eq!(&b[34..40], &[2, 0, 1, 0, 1, 0]);
}
#[test]
fn uncertain_hardware_owners_are_never_dropped() {
    struct Owner(Rc<Cell<bool>>);
    impl Drop for Owner {
        fn drop(&mut self) {
            self.0.set(true)
        }
    }
    let gone = Rc::new(Cell::new(false));
    let w = Rc::new(Wire::default());
    w.send_error.set(true);
    {
        let mut e = unsafe { apr::Endpoint::from_qualified_channel(Link(w), Owner(gone.clone())) };
        assert!(e.submit(1, &[], 1).is_err());
    }
    assert!(!gone.get());
    let gone = Rc::new(Cell::new(false));
    let (s, _) = amp();
    s.borrow_mut().fail_write = true;
    {
        let mut a = unsafe { Amplifier::from_powered_geni(Bus(s), Owner(gone.clone())) };
        a.inspect().unwrap();
        assert!(a.configure_muted_48k16().is_err());
    }
    assert!(!gone.get());
}
#[test]
fn native_adapter_retains_owner_on_geni_admission_failure_without_writes() {
    struct Owner(Rc<Cell<bool>>);
    impl Drop for Owner {
        fn drop(&mut self) {
            self.0.set(true)
        }
    }
    struct Regs(Rc<Cell<usize>>);
    impl qcom_geni::Registers for Regs {
        fn read32(&self, _: u32) -> qcom_geni::Result<u32> {
            Ok(0)
        }
        fn write32(&mut self, _: u32, _: u32) -> qcom_geni::Result<()> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
        fn now_us(&self) -> u64 {
            0
        }
        fn pause(&mut self) {}
    }
    let gone = Rc::new(Cell::new(false));
    let writes = Rc::new(Cell::new(0));
    let result =
        unsafe { crate::native::NativeAmplifier::from_platform_owner(Regs(writes.clone()), Owner(gone.clone())) };
    assert!(matches!(result, Err(Error::Transport(qcom_geni::Error::Unsupported))));
    assert!(!gone.get());
    assert_eq!(writes.get(), 0);
}

/// The headset's port: a SLIMbus TX port on channel 7, mono s16, in-band only. The SLIMbus device
/// and the shared-channel mapping are the caller's (the board's evidence); these are test values.
#[cfg(feature = "headset-capture")]
#[test]
fn slimbus_capture_port_is_exact_and_inband() {
    // The verified values, straight from the stock tree: device 2 (`AFE_SLIMBUS_DEVICE_2` = 1) and
    // no shared channels.
    let device = afe::AFE_SLIMBUS_DEVICE_2;
    let b = SlimbusConfig::hands_free(16_000).encode(afe::SLIMBUS_7_TX).unwrap();
    // The v2 envelope: port, payload size 36, and no addresses or memory-map handle.
    assert_eq!(&b[..4], &[0x0F, 0x40, 36, 0]);
    assert_eq!(&b[4..16], &[0; 12]);
    // The parameter header, then `afe_param_id_slimbus_cfg` (q6afe.c:420-466).
    assert_eq!(&b[16..20], &0x0001_020cu32.to_le_bytes());
    assert_eq!(&b[20..24], &0x0001_0212u32.to_le_bytes());
    assert_eq!(&b[24..26], &24u16.to_le_bytes());
    assert_eq!(&b[26..28], &[0, 0]);
    assert_eq!(&b[28..32], &1u32.to_le_bytes(), "AFE_API_VERSION_SLIMBUS_CONFIG");
    assert_eq!(&b[32..34], &device.to_le_bytes(), "AFE_SLIMBUS_DEVICE_2");
    assert_eq!(device, 1, "the R11 techpack's value for the second SLIMbus block");
    assert_eq!(&b[34..36], &16u16.to_le_bytes(), "16-bit samples");
    assert_eq!(&b[36..38], &[0, 0], "the hardware converts nothing");
    assert_eq!(&b[38..40], &1u16.to_le_bytes(), "mono");
    assert_eq!(&b[40..48], &[161, 0, 0, 0, 0, 0, 0, 0], "the SCO port's shared channel");
    assert_eq!(&b[48..52], &16_000u32.to_le_bytes());
    // CVSD's back end is the narrowband rate, and nothing else is accepted here.
    let narrow = SlimbusConfig::hands_free(8_000).encode(afe::SLIMBUS_7_TX).unwrap();
    assert_eq!(&narrow[48..52], &8_000u32.to_le_bytes());
    for rate in [11_025, 44_100, 48_000, 0] {
        assert_eq!(SlimbusConfig::hands_free(rate).encode(afe::SLIMBUS_7_TX), Err(Error::Unsupported));
    }
    assert_eq!(SlimbusConfig::hands_free(16_000).encode(0x1006), Err(Error::Unsupported));
    // A mapping that is not a shared channel id (128-255) is refused, not truncated.
    let mut bad = SlimbusConfig::hands_free(16_000);
    bad.shared = [1, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(bad.encode(afe::SLIMBUS_7_TX), Err(Error::Unsupported));
}

/// Configure, start, poll to running, stop: the port's whole life, on the wire.
#[cfg(feature = "headset-capture")]
#[test]
fn slimbus_capture_port_configures_starts_and_stops() {
    let w = Rc::new(Wire::default());
    let mut p = afe::Port::new(endpoint(w.clone()), afe::SLIMBUS_7_TX).unwrap();
    // The I2S configuration is not this port's, and a start needs a configuration.
    assert_eq!(p.configure(config()), Err(Error::Unsupported));
    assert_eq!(p.start_capture(), Err(Error::Busy));
    p.configure_slimbus(SlimbusConfig::hands_free(16_000)).unwrap();
    assert_eq!(p.state(), afe::State::Configuring);
    assert_eq!(&w.sent.borrow()[0][20..24], &[0x0F, 0x40, 36, 0]);
    w.rx.borrow_mut().push_back(reply(1, afe::SET_PARAM_V2, 0));
    assert!(p.poll().unwrap());
    assert_eq!(p.state(), afe::State::Configured);

    p.start_capture().unwrap();
    assert_eq!(p.state(), afe::State::Starting);
    assert_eq!(&w.sent.borrow()[1][20..], &[0x0F, 0x40, 0, 0], "the port, and nothing else");
    assert!(!p.poll().unwrap());
    w.rx.borrow_mut().push_back(reply(2, afe::DEVICE_START, 0));
    assert!(p.poll().unwrap());
    assert_eq!(p.state(), afe::State::Running);

    p.stop().unwrap();
    assert_eq!(p.state(), afe::State::Stopping);
    w.rx.borrow_mut().push_back(reply(3, afe::DEVICE_STOP, 0));
    assert!(p.poll().unwrap());
    assert_eq!(p.state(), afe::State::Stopped);
}

/// A clock that never moves must not hang the wait: the poll count ends it as a timeout.
#[cfg(feature = "headset-capture")]
#[test]
fn a_frozen_clock_still_bounds_the_wait() {
    let w = Rc::new(Wire::default());
    let mut p = afe::Port::new(endpoint(w.clone()), afe::SLIMBUS_7_TX).unwrap();
    // No answer, and the transport's clock stays where it is.
    assert_eq!(p.configure_slimbus_and_start(SlimbusConfig::hands_free(16_000)), Err(Error::Timeout));
    assert_eq!(p.state(), afe::State::Uncertain);
}

/// A start the DSP refuses leaves the port uncertain, never running.
#[cfg(feature = "headset-capture")]
#[test]
fn a_refused_slimbus_start_is_not_running() {
    let w = Rc::new(Wire::default());
    let mut p = afe::Port::new(endpoint(w.clone()), afe::SLIMBUS_7_TX).unwrap();
    p.configure_slimbus(SlimbusConfig::hands_free(8_000)).unwrap();
    w.rx.borrow_mut().push_back(reply(1, afe::SET_PARAM_V2, 0));
    assert!(p.poll().unwrap());
    p.start_capture().unwrap();
    w.rx.borrow_mut().push_back(reply(2, afe::DEVICE_START, 5));
    assert_eq!(p.poll(), Err(Error::Dsp(5)));
    assert_eq!(p.state(), afe::State::Uncertain);
}
