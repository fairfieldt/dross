//! The speaker tone sequence: bytes against the R11/Linux layouts, order,
//! teardown on every failure, the PCM and the MAX98927 table. The end-to-end
//! cases run over the APR probe and a simulated ADSP on fake SMEM.
#[path = "support/adsp_peer.rs"]
mod peer;
use peer::*;
use qcom_audio::{
    Error, max98927,
    adsp_apr::Probe,
    adsp_glink::Edge,
    tone::{self, Action, Stage, Tone},
};
use std::{cell::RefCell, collections::BTreeMap};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}
fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
/// Packets compiled from R11 apr_audio-v2.h structs with Linux values by
/// tools/check-tone.py (tokens from 100, map handle 0x76543210, COPP 2): the
/// nine before the writes, the fifty writes (`write`, first and last checked
/// literally below) and the six after.
const HEAD: [(&str, &str); 9] = [
    ("ClockOn", "50024400040500000404000064000000f3000100200000000000000000000000000000008f02010090020100140000000100000006010000007017000100000001000000"),
    ("PortConfig", "50024400040500000404000065000000ef000100061020000000000000000000000000000c0201000d0201001400000001000000100002000100010080bb000000000000"),
    ("PortStart", "50021800040500000404000066000000e500010006100000"),
    ("Map", "50022800070500000704000067000000920d01000300010000000000000000100100000000b00e00"),
    ("Open", "50022400070501010704010168000000b30d01000000000000001000680c0100a50d0100"),
    ("CoppOpen", "50023000080506100804061069000000260301000000010006100000120301000200100080bb00000102000000000000"),
    ("Route", "5002240008050000080400006a0000002503010000000000010000000100010002000000"),
    ("Format", "50022c0007050101070401016b000000980d0100140000000200100080bb0000010000000102000000000000"),
    ("Run", "5002200007050101070401016c000000aa0d0100000000000000000000000000"),
];
const FIRST_WRITE: &str = "5002340007050101070401016d000000ab0d0100000000100100000010325476004b000000000000000000000000000000000000";
const LAST_WRITE: &str = "5002340007050101070401019e000000ab0d0100005b0e100100000010325476004b000031000000000000000000000000000000";
const TAIL: [(&str, &str); 6] = [
    ("Eos", "5002140007050101070401019f000000db0b0100"),
    ("Close", "500214000705010107040101a0000000cd0b0100"),
    ("Unmap", "500218000705000007040000a1000000940d010010325476"),
    ("CoppClose", "500214000805061008040200a200000027030100"),
    ("PortStop", "500218000405000004040000a3000000e600010006100000"),
    ("ClockOff", "500244000405000004040000a4000000f3000100200000000000000000000000000000008f02010090020100140000000100000006010000007017000100000000000000"),
];
/// Write `n` (token 0x6d + n, buffer IOVA + n x 19200, sequence n).
fn write(n: u32) -> String {
    format!(
        "500234000705010107040101{:08x}ab0d0100{:08x}0100000010325476004b0000{:08x}000000000000000000000000",
        (0x6d + n).swap_bytes(),
        (0x1000_0000 + n * 19_200).swap_bytes(),
        n.swap_bytes()
    )
}
fn expected() -> Vec<(&'static str, String)> {
    let mut v: Vec<_> = HEAD.iter().map(|&(n, b)| (n, b.to_string())).collect();
    v.extend((0..tone::PERIODS as u32).map(|n| ("Write", write(n))));
    v.extend(TAIL.iter().map(|&(n, b)| (n, b.to_string())));
    v
}

/// A reply as the phone's ADSP sends it (APR v1, 8-word header).
fn reply(request: &[u8], kind: u16, token: u32, opcode: u32, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 32];
    p[0..2].copy_from_slice(&(0x0081 | kind << 8).to_le_bytes());
    p[2..4].copy_from_slice(&((32 + payload.len()) as u16).to_le_bytes());
    p[4] = request[8];
    p[5] = 4;
    p[6..8].copy_from_slice(&request[10..12]);
    p[8] = request[4];
    p[9] = 5;
    p[10..12].copy_from_slice(&request[6..8]);
    p[12..16].copy_from_slice(&token.to_le_bytes());
    p[16..20].copy_from_slice(&opcode.to_le_bytes());
    p.extend_from_slice(payload);
    p
}
fn basic(request: &[u8], status: u32) -> Vec<u8> {
    let mut p = word(request, 16).to_le_bytes().to_vec();
    p.extend_from_slice(&status.to_le_bytes());
    reply(request, 1, word(request, 12), 0x0001_10e8, &p)
}
/// The ADSP's answer to `request`, or a failing status for `fail`.
fn answer(request: &[u8], fail: Option<(u32, u32)>) -> Vec<u8> {
    let op = word(request, 16);
    let token = word(request, 12);
    if let Some((f, status)) = fail {
        if f == op {
            return basic(request, status);
        }
    }
    match op {
        0x0001_0d92 => reply(request, 1, token, 0x0001_0d93, &0x7654_3210u32.to_le_bytes()),
        0x0001_0326 => reply(request, 1, token, 0x0001_0329, &[0, 0, 0, 0, 2, 0, 0, 0]),
        0x0001_0dab => {
            let mut p = request[20..32].to_vec();
            p.extend_from_slice(&[0; 4]);
            reply(request, 0, token, 0x0001_0d99, &p)
        }
        0x0001_0bdb => reply(request, 0, 0, 0x0001_0c1c, &[]),
        _ => basic(request, 0),
    }
}
#[derive(Debug, PartialEq)]
enum Seen {
    Tx(Stage, Vec<u8>),
    AmpOn,
    AmpOff,
}
/// Drive the sequence directly: `fail` answers one opcode with a status,
/// `silent` never answers one, `amp` fails one amplifier action.
fn drive(fail: Option<(u32, u32)>, silent: Option<u32>, amp: Option<Stage>) -> (Tone, Vec<Seen>) {
    let mut t = Tone::new(100).unwrap();
    let mut seen = Vec::new();
    let mut now = 1;
    for _ in 0..1000 {
        if t.done() {
            break;
        }
        now += 1000;
        match t.next(now).unwrap() {
            Some(Action::AmpOn) => {
                seen.push(Seen::AmpOn);
                t.amplifier(if amp == Some(Stage::AmpOn) { Err(Error::Readback) } else { Ok(()) });
            }
            Some(Action::AmpOff) => {
                seen.push(Seen::AmpOff);
                t.amplifier(if amp == Some(Stage::AmpOff) { Err(Error::Active) } else { Ok(()) });
            }
            Some(Action::Send(p)) => {
                let b = p.bytes().to_vec();
                seen.push(Seen::Tx(t.stage(), b.clone()));
                t.sent(now).unwrap();
                if silent != Some(word(&b, 16)) {
                    t.reply(&answer(&b, fail), now).unwrap();
                }
            }
            None => {
                now += 400_000;
                t.tick(now).unwrap();
            }
        }
    }
    assert!(t.done(), "sequence did not finish at {:?}", t.stage());
    (t, seen)
}
fn stages(seen: &[Seen]) -> Vec<String> {
    seen.iter()
        .map(|s| match s {
            Seen::Tx(stage, _) => format!("{stage:?}"),
            Seen::AmpOn => "AmpOn".into(),
            Seen::AmpOff => "AmpOff".into(),
        })
        .collect()
}

#[test]
fn every_packet_equals_the_compiled_r11_struct_with_linux_values() {
    let (t, seen) = drive(None, None, None);
    let tx: Vec<_> = seen.iter().filter_map(|s| if let Seen::Tx(stage, b) = s { Some((stage, b)) } else { None }).collect();
    let expected = expected();
    assert_eq!(tx.len(), expected.len());
    assert_eq!(write(0), FIRST_WRITE);
    assert_eq!(write(tone::PERIODS as u32 - 1), LAST_WRITE);
    for ((stage, bytes), (name, expected)) in tx.iter().zip(&expected) {
        assert_eq!(format!("{stage:?}"), *name);
        assert_eq!(**bytes, hex(expected), "{name}");
    }
    assert!(t.failure().is_none());
    assert!(t.rendered());
    assert_eq!(t.writes_done() as usize, tone::PERIODS);
    assert_eq!(t.cleanup_failures(), (0, None));
    assert!(!t.amp_on());
}
#[test]
fn linux_order_with_the_amplifier_only_around_the_writes() {
    let (_, seen) = drive(None, None, None);
    let mut order = vec!["ClockOn", "PortConfig", "PortStart", "Map", "Open", "CoppOpen", "Route", "Format", "Run", "AmpOn"];
    order.extend(["Write"; tone::PERIODS]);
    order.extend(["Eos", "AmpOff", "Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]);
    assert_eq!(stages(&seen), order);
}
#[test]
fn a_dsp_error_at_each_step_closes_only_what_was_opened_in_reverse() {
    let cases: [(u32, &[&str]); 9] = [
        (0x0001_00f3, &[]),
        (0x0001_00ef, &["ClockOff"]),
        (0x0001_00e5, &["ClockOff"]),
        (0x0001_0db3, &["Unmap", "PortStop", "ClockOff"]),
        (0x0001_0326, &["Close", "Unmap", "PortStop", "ClockOff"]),
        (0x0001_0325, &["Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]),
        (0x0001_0d98, &["Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]),
        (0x0001_0daa, &["Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]),
        (0x0001_0bcd, &[]),
    ];
    for (opcode, after) in cases {
        let (t, seen) = drive(Some((opcode, 2)), None, None);
        let names = stages(&seen);
        let i = seen.iter().position(|s| matches!(s, Seen::Tx(_, b) if word(b, 16) == opcode)).unwrap();
        if opcode == 0x0001_0bcd {
            // A failed close in the teardown is counted; the rest still runs.
            assert!(t.failure().is_none(), "{:?} {:?}", t.failure(), stages(&seen));
            assert_eq!(t.cleanup_failures().0, 1);
            assert_eq!(&names[i + 1..], ["Unmap", "CoppClose", "PortStop", "ClockOff"]);
            continue;
        }
        assert_eq!(t.failure().unwrap().error, Error::Dsp(2), "{opcode:#x}");
        assert_eq!(&names[i + 1..], after, "{opcode:#x}");
        assert!(!names.contains(&"AmpOn".to_string()));
    }
}
#[test]
fn a_failure_while_playing_turns_the_amplifier_off_first() {
    // No WRITE_DONE for the first write: timeout, then amplifier off, then closes.
    let (t, seen) = drive(None, Some(0x0001_0dab), None);
    let names = stages(&seen);
    assert_eq!(t.failure().unwrap().stage, Stage::Write);
    assert_eq!(t.failure().unwrap().error, Error::Timeout);
    let w = names.iter().position(|n| n == "Write").unwrap();
    assert_eq!(&names[w..], ["Write", "AmpOff", "Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]);
    // No RENDERED_EOS: same teardown after the EOS bound.
    let (t, seen) = drive(None, Some(0x0001_0bdb), None);
    assert_eq!(t.failure().unwrap().stage, Stage::Eos);
    let names = stages(&seen);
    let e = names.iter().position(|n| n == "Eos").unwrap();
    assert_eq!(&names[e..], ["Eos", "AmpOff", "Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]);
}
#[test]
fn amplifier_failures_still_close_everything() {
    let (t, seen) = drive(None, None, Some(Stage::AmpOn));
    assert_eq!(t.failure().unwrap().stage, Stage::AmpOn);
    let names = stages(&seen);
    let a = names.iter().position(|n| n == "AmpOn").unwrap();
    assert_eq!(&names[a..], ["AmpOn", "Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]);
    let (t, seen) = drive(None, None, Some(Stage::AmpOff));
    // After playback an amplifier-off failure is a teardown failure; the closes still run.
    assert!(t.failure().is_none());
    assert_eq!(t.cleanup_failures().1.unwrap().stage, Stage::AmpOff);
    assert!(t.rendered());
    let names = stages(&seen);
    let a = names.iter().position(|n| n == "AmpOff").unwrap();
    assert_eq!(&names[a..], ["AmpOff", "Close", "Unmap", "CoppClose", "PortStop", "ClockOff"]);
}
#[test]
fn transport_loss_leaves_only_the_amplifier_off() {
    let mut t = Tone::new(1).unwrap();
    let mut now = 0;
    loop {
        now += 1;
        match t.next(now).unwrap() {
            Some(Action::AmpOn) => t.amplifier(Ok(())),
            Some(Action::Send(p)) => {
                t.sent(now).unwrap();
                if t.stage() == Stage::Write {
                    break;
                }
                t.reply(&answer(p.bytes(), None), now).unwrap();
            }
            _ => unreachable!(),
        }
    }
    t.transport_lost(Error::Poisoned);
    assert_eq!(t.next(now + 1).unwrap(), Some(Action::AmpOff));
    t.amplifier(Ok(()));
    assert!(t.done());
    assert_eq!(t.failure().unwrap().stage, Stage::Write);
}
#[test]
fn replies_for_other_tokens_events_and_accepted_are_ignored() {
    let mut t = Tone::new(10).unwrap();
    let Some(Action::Send(p)) = t.next(1).unwrap() else { panic!() };
    let b = p.bytes().to_vec();
    t.sent(1).unwrap();
    let mut other = basic(&b, 0);
    other[12] ^= 1;
    t.reply(&other, 2).unwrap();
    let mut accepted = basic(&b, 0);
    accepted[16..20].copy_from_slice(&0x0001_00beu32.to_le_bytes());
    t.reply(&accepted, 3).unwrap();
    let event = reply(&b, 0, 0, 0x0001_0109, &[1, 2, 3, 4]);
    t.reply(&event, 4).unwrap();
    assert_eq!(t.stage(), Stage::ClockOn);
    assert_eq!(t.ignored, 3);
    // Same token, wrong opcode inside BASIC: the step fails.
    let mut wrong = basic(&b, 0);
    wrong[32..36].copy_from_slice(&0x0001_00efu32.to_le_bytes());
    t.reply(&wrong, 5).unwrap();
    assert_eq!(t.failure().unwrap().error, Error::Malformed);
    assert!(t.done());
}
#[test]
fn a_write_done_for_another_buffer_fails_the_step() {
    let mut t = Tone::new(1).unwrap();
    let mut now = 0;
    loop {
        now += 1;
        match t.next(now).unwrap() {
            Some(Action::AmpOn) => t.amplifier(Ok(())),
            Some(Action::Send(p)) => {
                t.sent(now).unwrap();
                let mut r = answer(p.bytes(), None);
                if t.stage() == Stage::Write {
                    r[32] ^= 0x40;
                    t.reply(&r, now).unwrap();
                    break;
                }
                t.reply(&r, now).unwrap();
            }
            _ => unreachable!(),
        }
    }
    assert_eq!(t.failure().unwrap().error, Error::Malformed);
    assert_eq!(t.next(now + 1).unwrap(), Some(Action::AmpOff));
}
#[test]
fn reset_event_is_transport_loss() {
    let mut t = Tone::new(1).unwrap();
    let Some(Action::Send(p)) = t.next(1).unwrap() else { panic!() };
    t.sent(1).unwrap();
    let r = reply(p.bytes(), 0, 0, 0x0001_30d7, &[]);
    assert_eq!(t.reply(&r, 2), Err(Error::Poisoned));
    assert!(t.done());
}
#[test]
fn pcm_is_five_seconds_of_1khz_at_minus_12_dbfs_with_fades() {
    let mut pcm = vec![0xa5u8; tone::MAPPING_BYTES];
    tone::fill_pcm(&mut pcm).unwrap();
    assert_eq!(tone::PCM_BYTES, 960_000);
    assert_eq!(tone::MAPPING_BYTES, 962_560);
    assert!(pcm[tone::PCM_BYTES..].iter().all(|&b| b == 0));
    let samples: Vec<i16> = pcm[..tone::PCM_BYTES].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    let frames: Vec<(i16, i16)> = samples.chunks(2).map(|c| (c[0], c[1])).collect();
    assert_eq!(frames.len(), 240_000);
    assert!(frames.iter().all(|(l, r)| l == r));
    let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
    assert_eq!(peak, 8231);
    assert!((20.0 * (f64::from(peak) / 32768.0).log10() + 12.0).abs() < 0.01);
    // Fades: silent at both ends, full level only after 20 ms.
    assert_eq!(frames[0].0, 0);
    assert_eq!(frames[239_999].0, 0);
    assert!(frames[..480].iter().all(|(l, _)| l.unsigned_abs() <= 4116));
    // 1 kHz: 48 samples per period at 48 kHz.
    for (i, (l, _)) in frames[960..1008].iter().enumerate() {
        let expected = (8231.0 * (2.0 * std::f64::consts::PI * i as f64 / 48.0).sin()).round();
        assert!((f64::from(*l) - expected).abs() <= 1.0, "{i}");
    }
    assert_eq!(tone::fill_pcm(&mut [0; 16]), Err(Error::Invalid));
    // In pieces, as the kernel fills its buffer: the same bytes.
    let mut pieces = vec![0x5au8; tone::MAPPING_BYTES];
    for (i, chunk) in pieces.chunks_mut(16_384).enumerate() {
        tone::pcm_at(i * 16_384, chunk).unwrap();
    }
    assert_eq!(pieces, pcm);
    assert_eq!(tone::pcm_at(2, &mut [0; 4]), Err(Error::Invalid));
    assert_eq!(tone::pcm_at(0, &mut [0; 6]), Err(Error::Invalid));
    assert_eq!(tone::pcm_at(tone::MAPPING_BYTES - 4, &mut [0; 8]), Err(Error::Invalid));
}

/// MAX98927 behind a recording bus.
#[derive(Default)]
struct Bus {
    regs: BTreeMap<u16, u8>,
    writes: Vec<(u16, u8)>,
    stuck: Option<u16>,
    log: Vec<max98927::Access>,
}
struct Amp<'a>(&'a RefCell<Bus>);
impl qcom_geni::I2c for Amp<'_> {
    fn write(&mut self, address: u8, b: &[u8]) -> qcom_geni::Result<()> {
        assert_eq!(address, 0x3a);
        assert_eq!(b.len(), 3);
        let r = u16::from_be_bytes([b[0], b[1]]);
        assert!(max98927::tone_write_allowed(r, b[2]), "write {r:#x}={:#x} outside the fence", b[2]);
        let mut s = self.0.borrow_mut();
        s.log.push(max98927::Access::Write(r, b[2]));
        s.writes.push((r, b[2]));
        if s.stuck != Some(r) {
            s.regs.insert(r, b[2]);
        }
        Ok(())
    }
    fn write_read(&mut self, address: u8, b: &[u8], v: &mut [u8]) -> qcom_geni::Result<()> {
        assert_eq!(address, 0x3a);
        let r = u16::from_be_bytes([b[0], b[1]]);
        assert!(max98927::tone_read_allowed(r), "read {r:#x} outside the fence");
        self.0.borrow_mut().log.push(max98927::Access::Read(r));
        v[0] = *self.0.borrow().regs.get(&r).unwrap_or(&0);
        Ok(())
    }
}
#[test]
fn amplifier_setup_is_r11_order_with_r11_digital_gain_lowest_speaker_gain_and_no_transmit() {
    let bus = RefCell::new(Bus::default());
    bus.borrow_mut().regs.insert(0x1ff, 0x40);
    bus.borrow_mut().regs.insert(0x20, 0x03);
    assert_eq!(max98927::prepare_tone(&mut Amp(&bus)), Ok(0x40));
    let b = bus.borrow();
    // Never enabled during setup; speaker gain is the lowest non-mute code,
    // digital gain is R11's.
    assert!(!b.writes.iter().any(|&(r, v)| [0x3a, 0xff].contains(&r) && v & 1 != 0));
    assert_eq!(b.regs[&0x3c], 0x01);
    assert_eq!(b.regs[&0x36], 0x38);
    // No PCM transmit, no V/I measurement.
    assert_eq!((b.regs[&0x1a], b.regs[&0x1b], b.regs[&0x1c], b.regs[&0x1d], b.regs[&0x3e]), (0, 0, 0xff, 0xff, 0));
    assert!(!b.writes.iter().any(|&(r, _)| r == 0x1e));
    // Serial: I2S 16-bit (reserved bits kept), slave, BSEL 32, 48 kHz.
    assert_eq!((b.regs[&0x20], b.regs[&0x21], b.regs[&0x22], b.regs[&0x23], b.regs[&0x24]), (0x43, 0, 2, 8, 0x88));
    assert_eq!(b.writes.len(), max98927::TONE_SETUP.len() + 1 + 5);
}
#[test]
fn amplifier_refuses_an_inherited_enable_and_checks_readback() {
    let bus = RefCell::new(Bus::default());
    bus.borrow_mut().regs.insert(0xff, 1);
    assert_eq!(max98927::prepare_tone(&mut Amp(&bus)), Err(Error::Active));
    assert!(bus.borrow().writes.is_empty());
    let bus = RefCell::new(Bus { stuck: Some(0x3c), ..Default::default() });
    assert_eq!(max98927::prepare_tone(&mut Amp(&bus)), Err(Error::Readback));
}
#[test]
fn amplifier_enable_checks_gains_and_disable_clears_both() {
    let bus = RefCell::new(Bus::default());
    max98927::prepare_tone(&mut Amp(&bus)).unwrap();
    max98927::enable(&mut Amp(&bus)).unwrap();
    assert_eq!((bus.borrow().regs[&0x3a], bus.borrow().regs[&0xff]), (1, 1));
    let n = bus.borrow().writes.len();
    assert_eq!(bus.borrow().writes[n - 2..], [(0x3a, 1), (0xff, 1)]);
    max98927::enabled(&mut Amp(&bus)).unwrap();
    max98927::disable(&mut Amp(&bus)).unwrap();
    assert_eq!(bus.borrow().writes[n..], [(0xff, 0), (0x3a, 0)]);
    // Gain changed behind its back: no enable.
    bus.borrow_mut().regs.insert(0x3c, 0x05);
    assert_eq!(max98927::enable(&mut Amp(&bus)), Err(Error::Readback));
    assert_eq!(bus.borrow().regs[&0x3a], 0);
    // An enable bit that will not clear is reported.
    let bus = RefCell::new(Bus { stuck: Some(0xff), ..Default::default() });
    bus.borrow_mut().regs.insert(0xff, 1);
    assert_eq!(max98927::disable(&mut Amp(&bus)), Err(Error::Active));
    assert_eq!(bus.borrow().writes, [(0xff, 0), (0x3a, 0)]);
}
#[test]
fn enable_follows_r11_cached_update_bits_with_no_read_right_after_power_up() {
    use max98927::Access::{Read, Write};
    let bus = RefCell::new(Bus::default());
    max98927::prepare_tone(&mut Amp(&bus)).unwrap();
    bus.borrow_mut().log.clear();
    max98927::enable(&mut Amp(&bus)).unwrap();
    assert_eq!(
        bus.borrow().log,
        [Read(0x3c), Read(0x36), Read(0x3a), Write(0x3a, 1), Read(0xff), Write(0xff, 1)],
        "nothing is read after GLOBAL_EN is set"
    );
    max98927::enabled(&mut Amp(&bus)).unwrap();
    assert_eq!(max98927::raw_status(&mut Amp(&bus)), Ok([0, 0, 0]));
    // A traced bus names the failing access.
    let bus = RefCell::new(Bus { stuck: Some(0xff), ..Default::default() });
    max98927::prepare_tone(&mut Amp(&bus)).unwrap();
    let mut traced = max98927::Traced::new(Amp(&bus));
    max98927::enable(&mut traced).unwrap();
    assert_eq!(max98927::enabled(&mut traced), Err(Error::Readback));
    assert_eq!(traced.last, Some(Read(0xff)));
    assert_eq!(format!("{}", Write(0xff, 1)), "write 0x00ff=0x01");
}
/// The output cap (max98927.rs and tone.rs): -12 dBFS samples, digital gain
/// 0x38, speaker gain +3 dB, enforced where the PCM and the gains are set.
/// Evidence: results/oneplus-6/port-20261111/audio/tone-diag-1/reading.md.
#[test]
fn output_cap_holds_for_samples_and_gains() {
    assert_eq!((tone::MAX_PEAK, max98927::DIGITAL_GAIN_CODE, max98927::SPEAKER_GAIN_CODE), (8231, 0x38, 0x01));
    assert!(tone::PEAK <= tone::MAX_PEAK);
    assert!(20.0 * (f64::from(tone::MAX_PEAK) / 32768.0).log10() <= -12.0 + 0.01);
    let mut pcm = vec![0u8; tone::MAPPING_BYTES];
    tone::fill_pcm(&mut pcm).unwrap();
    assert!(pcm.chunks(2).all(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs() <= tone::MAX_PEAK as u16));
    // Louder gains are refused by the fence, and no setup row exceeds the cap.
    for value in [0x39, 0x40, 0x7f, 0xff] {
        assert!(!max98927::tone_write_allowed(0x36, value), "{value:#x}");
    }
    for value in [0x02, 0x03, 0x05, 0xff] {
        assert!(!max98927::tone_write_allowed(0x3c, value), "{value:#x}");
    }
    assert!(max98927::tone_write_allowed(0x36, 0x38) && max98927::tone_write_allowed(0x3c, 0x01));
    assert!(!max98927::within_cap(0x36, 0x39) && !max98927::within_cap(0x3c, 0x05));
    assert!(max98927::TONE_SETUP.iter().all(|&(r, v, _)| max98927::within_cap(r, v)));
}
#[test]
fn the_fence_refuses_other_amplifier_writes() {
    assert!(!max98927::tone_write_allowed(0x3c, 0x05));
    assert!(max98927::tone_write_allowed(0x36, 0x38));
    assert!(!max98927::tone_write_allowed(0x36, 0x00));
    assert!(!max98927::tone_write_allowed(0x36, 0x7f));
    // No flag clear, no clock monitor enable, no V/I feedback.
    assert!(!max98927::tone_write_allowed(0x0d, 0xff));
    assert!(!max98927::tone_write_allowed(0x11, 0x01));
    assert!(!max98927::tone_write_allowed(0x3e, 0x03));
    assert!(!max98927::tone_write_allowed(0x1a, 0x03));
    assert!(!max98927::tone_write_allowed(0x100, 0x01));
    assert!(!max98927::tone_write_allowed(0xff, 0x03));
    assert!(max98927::tone_write_allowed(0xff, 1));
    assert!(max98927::tone_write_allowed(0x20, 0x43));
    assert!(!max98927::tone_write_allowed(0x20, 0x44));
}

/// The whole sequence over the APR probe and a simulated ADSP on fake SMEM,
/// as the kernel polls it.
fn over_glink(audio: AudioDsp) -> (Tone, Peer, Vec<&'static str>) {
    let s = Script { reply: Reply::Phone, ..Script::default() };
    let mut w = world(&s);
    let mut edge = Edge::new(DESC, TX).unwrap();
    edge.activate(&mut w).unwrap();
    let mut probe = Probe::new(edge, 0, 1_000_000).unwrap();
    let mut peer = Peer::new(s);
    peer.audio = Some(audio);
    let mut now = 0;
    loop {
        if probe.needs_rx() {
            probe.attach_rx(RX, s.rx_bytes).unwrap();
        }
        if probe.step(&mut w, now).unwrap().is_some() {
            break;
        }
        peer.run(&mut w, now);
        now += STEP_US;
        assert!(now < 1_000_000);
    }
    probe.extend_deadline(now + 20_000_000).unwrap();
    let mut t = Tone::new(2).unwrap();
    let mut amp = Vec::new();
    while !t.done() {
        if probe.can_send() {
            match t.next(now).unwrap() {
                Some(Action::Send(p)) => {
                    probe.send(&mut w, p.bytes(), now).unwrap();
                    t.sent(now).unwrap();
                }
                Some(Action::AmpOn) => {
                    amp.push("on");
                    t.amplifier(Ok(()));
                }
                Some(Action::AmpOff) => {
                    amp.push("off");
                    t.amplifier(Ok(()));
                }
                None => {}
            }
        }
        while let Some(packet) = probe.poll(&mut w, now).unwrap() {
            t.reply(&packet, now).unwrap();
        }
        t.tick(now).unwrap();
        peer.run(&mut w, now);
        now += STEP_US;
        assert!(now < 20_000_000, "stuck at {:?}", t.stage());
    }
    (t, peer, amp)
}
#[test]
fn whole_tone_over_the_apr_channel_with_paced_write_done() {
    let (t, peer, amp) = over_glink(AudioDsp { write_us: 100_000, eos_us: 50_000, ..Default::default() });
    assert!(t.failure().is_none(), "{:?}", t.failure());
    assert!(t.rendered());
    assert_eq!(amp, ["on", "off"]);
    let audio = peer.audio.unwrap();
    let ops: Vec<u32> = audio.requests.iter().map(|r| word(r, 16)).collect();
    let mut want = vec![0x100f3, 0x100ef, 0x100e5, 0x10d92, 0x10db3, 0x10326, 0x10325, 0x10d98, 0x10daa];
    want.extend([0x10dab; tone::PERIODS]);
    want.extend([0x10bdb, 0x10bcd, 0x10d94, 0x10327, 0x100e6, 0x100f3]);
    assert_eq!(ops, want);
    // The real map handle and COPP went into the later commands.
    assert_eq!(word(&audio.requests[9], 28), MAP_HANDLE);
    assert_eq!(u16::from_le_bytes([audio.requests[6][32], audio.requests[6][33]]), COPP_ID);
    let close = 9 + tone::PERIODS + 3;
    assert_eq!(word(&audio.requests[close], 16), 0x10327);
    assert_eq!(u16::from_le_bytes([audio.requests[close][10], audio.requests[close][11]]), COPP_ID);
    assert_eq!(t.map_handle(), None);
    assert_eq!(t.copp(), None);
}
#[test]
fn silent_dsp_over_the_apr_channel_still_ends_with_the_amplifier_off() {
    let (t, peer, amp) =
        over_glink(AudioDsp { write_us: 100_000, eos_us: 50_000, silent: vec![0x10bdb, 0x10bcd], ..Default::default() });
    assert_eq!(t.failure().unwrap().stage, Stage::Eos);
    assert_eq!(amp, ["on", "off"]);
    assert_eq!(t.cleanup_failures().0, 1);
    let ops: Vec<u32> = peer.audio.unwrap().requests.iter().map(|r| word(r, 16)).collect();
    assert_eq!(ops[9 + tone::PERIODS..], [0x10bdb, 0x10bcd, 0x10d94, 0x10327, 0x100e6, 0x100f3]);
}
#[test]
fn tone_2_last_reply_decodes_as_the_clock_off_success() {
    // results/oneplus-6/port-20261111/tone-2 console (OCR): the 40-byte reply at 81 ms.
    let b = hex("8101280004040000040500000d010000e8100100020f0004226ba40000000000f300010000000000");
    let text = format!("{}", tone::Described(&b));
    assert_eq!(text, "AFE APR_BASIC_RSP_RESULT token 0x10d for AFE_SVC_CMD_SET_PARAM (0x100f3) status 0x0");
    // From the kernel's first token 0x100, token 0x10d is the 14th command:
    // ClockOn..Run (9), then the teardown after a failed amplifier-on: Close,
    // Unmap, CoppClose, PortStop, ClockOff. Replay that order from token 100.
    let (t, seen) = drive(None, None, Some(Stage::AmpOn));
    let tx: Vec<_> = seen.iter().filter_map(|s| if let Seen::Tx(stage, b) = s { Some((*stage, word(b, 12))) } else { None }).collect();
    assert_eq!(tx.len(), 14);
    assert_eq!(tx.last(), Some(&(Stage::ClockOff, 100 + 13)));
    assert_eq!(t.cleanup_failures().0, 0);
}

/// The 6T's tone: the same sine and fades 6 dB lower, -18 dBFS.
#[test]
fn the_6t_tone_is_the_same_sine_six_db_lower() {
    assert_eq!(tone::PEAK_TFA9894, 4125);
    assert!((20.0 * (f64::from(tone::PEAK_TFA9894) / 32768.0).log10() + 18.0).abs() < 0.01);
    let mut quiet = vec![0u8; tone::MAPPING_BYTES];
    for (i, chunk) in quiet.chunks_mut(16_384).enumerate() {
        tone::pcm_at_peak(i * 16_384, chunk, tone::PEAK_TFA9894).unwrap();
    }
    let samples: Vec<i16> = quiet.chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    assert_eq!(samples.iter().map(|s| s.unsigned_abs()).max(), Some(4125));
    // Mid-tone, one period follows 4125 sin(2 pi k / 48) within the table's
    // rounding and the integer scaling's truncation.
    for (i, s) in samples[2 * 960..2 * 1008].iter().step_by(2).enumerate() {
        let expected = 4125.0 * (2.0 * std::f64::consts::PI * i as f64 / 48.0).sin();
        assert!((f64::from(*s) - expected).abs() <= 1.5, "{i}");
    }
    // At PEAK it is the 6's tone, byte for byte; above PEAK it is refused.
    let mut loud = vec![0u8; 16_384];
    let mut six = vec![0u8; 16_384];
    tone::pcm_at_peak(0, &mut loud, tone::PEAK).unwrap();
    tone::pcm_at(0, &mut six).unwrap();
    assert_eq!(loud, six);
    assert_eq!(tone::pcm_at_peak(0, &mut [0; 4], tone::PEAK + 1), Err(Error::Invalid));
    assert_eq!(tone::pcm_at_peak(0, &mut [0; 4], -1), Err(Error::Invalid));
}
