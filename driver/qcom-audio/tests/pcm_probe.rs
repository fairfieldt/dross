#[path = "../src/pcm_probe.rs"]
mod pcm_probe;
use pcm_probe::*;
fn u32at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn put32(b: &mut [u8], i: usize, x: u32) {
    b[i..i + 4].copy_from_slice(&x.to_le_bytes());
}
fn plan() -> Plan {
    Plan::new(7, AudioIova::new(0x12345000, MAPPING_BYTES, AUDIO_SID).unwrap(), 100, 0, 3_000_000).unwrap()
}
fn amp(stage: Stage) -> AmpReadback {
    let on = u8::from(stage == Stage::Unmute);
    AmpReadback { global: on, amplifier: on, speaker_gain: 1, digital_gain: 0 }
}
fn reply(s: &Step, op: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let Work::Apr(p) = &s.work else { panic!("APR") };
    let tx = p.bytes();
    let mut b = vec![0; 20 + payload.len()];
    b[..20].copy_from_slice(&tx[..20]);
    b[..2].copy_from_slice(&(0x50u16 | u16::from(kind) << 8).to_le_bytes());
    b[2..4].copy_from_slice(&((20 + payload.len()) as u16).to_le_bytes());
    b[4] = tx[8];
    b[5] = 4;
    b[6..8].copy_from_slice(&tx[10..12]);
    b[8] = tx[4];
    b[9] = 5;
    b[10..12].copy_from_slice(&tx[6..8]);
    put32(&mut b, 16, op);
    b[20..].copy_from_slice(payload);
    b
}
fn basic(s: &Step, status: u32) -> Vec<u8> {
    let Work::Apr(p) = &s.work else { panic!() };
    let mut b = [0; 8];
    put32(&mut b, 0, u32at(p.bytes(), 16));
    put32(&mut b, 4, status);
    reply(s, 0x110e8, 1, &b)
}
fn success(s: &Step) -> Vec<u8> {
    match s.stage {
        Stage::Map => reply(s, 0x10d93, 1, &0x76543210u32.to_le_bytes()),
        Stage::CoppOpen => reply(s, 0x10329, 1, &[0, 0, 0, 0, 2, 0, 0, 0]),
        Stage::Write => {
            let Work::Apr(p) = &s.work else { panic!() };
            let mut payload = p.bytes()[20..32].to_vec();
            payload.extend(0u32.to_le_bytes());
            reply(s, 0x10d99, 0, &payload)
        }
        Stage::Eos => reply(s, 0x10c1c, 0, &[]),
        _ => basic(s, 0),
    }
}
fn finish_step(p: &mut Plan, s: &Step, now: u64) {
    match &s.work {
        Work::Amp(_) => p.amplifier(s.ticket, amp(s.stage), now, 7).unwrap(),
        Work::Apr(_) => {
            p.published(s.ticket, now, 7).unwrap();
            assert!(p.accept(&success(s), now, 7).unwrap());
        }
    }
}
fn reach(target: Stage) -> (Plan, Step) {
    let mut p = plan();
    let mut now = 1;
    loop {
        let s = p.next(now, 7).unwrap().unwrap();
        if s.stage == target {
            return (p, s);
        }
        finish_step(&mut p, &s, now);
        now += 1;
    }
}
#[test]
fn all_dependencies_complete_once_then_map_and_amp_can_be_considered_stopped() {
    let mut p = plan();
    let mut stages = vec![];
    let mut now = 1;
    let mut tickets = vec![];
    while let Some(s) = p.next(now, 7).unwrap() {
        stages.push(s.stage);
        assert!(!tickets.contains(&s.ticket));
        tickets.push(s.ticket);
        assert!(!p.complete());
        finish_step(&mut p, &s, now);
        now += 1;
    }
    assert_eq!(
        stages,
        [
            Stage::PrepareMuted,
            Stage::ClockOn,
            Stage::I2sConfig,
            Stage::AfeStart,
            Stage::Map,
            Stage::StreamOpen,
            Stage::MediaFormat,
            Stage::CoppOpen,
            Stage::MatrixMap,
            Stage::Run,
            Stage::Unmute,
            Stage::Write,
            Stage::Eos,
            Stage::Mute,
            Stage::StreamClose,
            Stage::CoppClose,
            Stage::AfeStop,
            Stage::ClockOff,
            Stage::Unmap
        ]
    );
    assert!(p.complete());
    assert_eq!(p.map_handle(), None);
}
#[test]
fn no_basic_success_or_accepted_substitutes_for_special_reply() {
    for stage in [Stage::Map, Stage::CoppOpen, Stage::Write, Stage::Eos] {
        let (mut p, s) = reach(stage);
        p.published(s.ticket, 100, 7).unwrap();
        assert!(!p.accept(&basic(&s, 0), 101, 7).unwrap());
        let Work::Apr(packet) = &s.work else { panic!() };
        assert!(!p.accept(&reply(&s, 0x100be, 1, &packet.bytes()[16..20]), 102, 7).unwrap());
        assert_eq!(p.stage(), stage);
        assert!(p.accept(&success(&s), 103, 7).unwrap());
    }
}
#[test]
fn no_ack_before_full_publication_no_second_publication_and_no_retry_after_error() {
    let (mut p, s) = reach(Stage::ClockOn);
    assert_eq!(p.accept(&success(&s), 99, 7), Err(Error::Sequence));
    assert_eq!(p.stage(), Stage::Uncertain);
    let (mut p, s) = reach(Stage::ClockOn);
    p.published(s.ticket, 99, 7).unwrap();
    assert_eq!(p.published(s.ticket, 100, 7), Err(Error::Sequence));
    assert_eq!(p.stage(), Stage::Uncertain);
    let (mut p, s) = reach(Stage::Map);
    p.published(s.ticket, 99, 7).unwrap();
    assert_eq!(p.transport_failed(), Error::Poisoned);
    assert_eq!(p.accept(&success(&s), 100, 7), Err(Error::Poisoned));
    assert!(!p.complete());
}
#[test]
fn forged_basic_headers_original_opcode_and_all_truncations_poison() {
    let (_, s) = reach(Stage::ClockOn);
    let valid = success(&s);
    for index in [0, 2, 4, 5, 6, 8, 9, 10, 12, 16, 20] {
        let (mut p, t) = reach(Stage::ClockOn);
        p.published(t.ticket, 99, 7).unwrap();
        let mut b = valid.clone();
        b[index] ^= 1;
        assert!(p.accept(&b, 100, 7).is_err(), "index{index}");
        assert_eq!(p.stage(), Stage::Uncertain);
    }
    for len in 0..valid.len() {
        let (mut p, t) = reach(Stage::ClockOn);
        p.published(t.ticket, 99, 7).unwrap();
        assert!(p.accept(&valid[..len], 100, 7).is_err());
    }
    let (mut p, s) = reach(Stage::ClockOn);
    p.published(s.ticket, 99, 7).unwrap();
    assert_eq!(p.accept(&basic(&s, 7), 100, 7), Err(Error::Dsp(7)));
}
#[test]
fn map_needs_actual_nonzero_handle_copp_needs_status_reserved_and_valid_id() {
    for stage in [Stage::Map, Stage::CoppOpen] {
        let (_, s) = reach(stage);
        let b = success(&s);
        for at in if stage == Stage::Map { vec![20, 21, 22, 23] } else { vec![20, 24, 26] } {
            let (mut p, t) = reach(stage);
            p.published(t.ticket, 99, 7).unwrap();
            let mut bad = b.clone();
            if stage == Stage::Map {
                bad[20..24].fill(0)
            } else {
                bad[at] = 255
            }
            assert!(p.accept(&bad, 100, 7).is_err());
            assert_eq!(p.stage(), Stage::Uncertain);
        }
    }
    let (mut p, s) = reach(Stage::CoppOpen);
    p.published(s.ticket, 99, 7).unwrap();
    let mut b = success(&s);
    b[24] = 0;
    assert!(p.accept(&b, 100, 7).unwrap());
    assert_eq!(p.copp_id(), Some(0));
}
#[test]
fn write_done_requires_exact_iova_sid_map_token_status_and_never_early_eos() {
    let (_, s) = reach(Stage::Write);
    let b = success(&s);
    for at in [6, 10, 12, 20, 24, 28, 32] {
        let (mut p, t) = reach(Stage::Write);
        p.published(t.ticket, 99, 7).unwrap();
        let mut bad = b.clone();
        bad[at] ^= 1;
        assert!(p.accept(&bad, 100, 7).is_err(), "field{at}");
        assert!(!p.complete());
    }
    let (mut p, s) = reach(Stage::Write);
    p.published(s.ticket, 99, 7).unwrap();
    let early = reply(&s, 0x10c1c, 0, &[]);
    assert!(!p.accept(&early, 100, 7).unwrap());
    assert_eq!(p.stage(), Stage::Write);
    assert!(p.accept(&success(&s), 101, 7).unwrap());
    assert_eq!(p.stage(), Stage::Eos);
}
#[test]
fn eos_requires_rendered_event_private_ports_and_epoch_not_plain_eos_or_basic_ack() {
    let (mut p, s) = reach(Stage::Eos);
    p.published(s.ticket, 99, 7).unwrap();
    assert!(!p.accept(&reply(&s, 0x10bdd, 0, &[]), 100, 7).unwrap());
    assert!(!p.accept(&basic(&s, 0), 101, 7).unwrap());
    let mut b = success(&s);
    put32(&mut b, 12, 0);
    assert!(p.accept(&b, 102, 7).unwrap());
    assert_eq!(p.stage(), Stage::Mute);
    let (mut p, s) = reach(Stage::Eos);
    p.published(s.ticket, 99, 7).unwrap();
    let mut b = success(&s);
    b[10] ^= 1;
    assert!(p.accept(&b, 100, 7).is_err());
    let (mut p, s) = reach(Stage::Eos);
    p.published(s.ticket, 99, 7).unwrap();
    assert_eq!(p.accept(&success(&s), 100, 8), Err(Error::Epoch));
}
#[test]
fn explicit_both_enable_bits_and_lowest_gains_required_stock_mute_typo_refused() {
    for stage in [Stage::PrepareMuted, Stage::Unmute, Stage::Mute] {
        for which in 0..4 {
            let (mut p, s) = reach(stage);
            let mut v = amp(stage);
            match which {
                0 => v.global ^= 1,
                1 => v.amplifier ^= 1,
                2 => v.speaker_gain = 2,
                _ => v.digital_gain = 1,
            };
            assert!(p.amplifier(s.ticket, v, 100, 7).is_err());
            assert_eq!(p.stage(), Stage::Uncertain);
        }
    }
    let (mut p, s) = reach(Stage::Mute);
    let mut stock = amp(Stage::Mute);
    stock.amplifier = 1;
    assert!(p.amplifier(s.ticket, stock, 100, 7).is_err());
    assert!(p.map_handle().is_some());
}
#[test]
fn eof_at_every_phase_retains_uncertainty_and_no_mapclose_success() {
    for stage in [
        Stage::PrepareMuted,
        Stage::ClockOn,
        Stage::I2sConfig,
        Stage::AfeStart,
        Stage::Map,
        Stage::StreamOpen,
        Stage::MediaFormat,
        Stage::CoppOpen,
        Stage::MatrixMap,
        Stage::Run,
        Stage::Unmute,
        Stage::Write,
        Stage::Eos,
        Stage::Mute,
        Stage::StreamClose,
        Stage::CoppClose,
        Stage::AfeStop,
        Stage::ClockOff,
        Stage::Unmap,
    ] {
        let (mut p, _) = reach(stage);
        p.transport_failed();
        assert_eq!(p.next(100, 7), Err(Error::Poisoned));
        assert!(!p.complete());
    }
}
#[test]
fn time_reversal_epoch_change_absolute_command_whole_and_stalled_poll_bounds() {
    let (mut p, s) = reach(Stage::ClockOn);
    assert_eq!(p.published(s.ticket, 0, 7), Err(Error::Deadline));
    let (mut p, s) = reach(Stage::ClockOn);
    assert_eq!(p.published(s.ticket, 10, 8), Err(Error::Epoch));
    let (mut p, s) = reach(Stage::ClockOn);
    assert_eq!(p.published(s.ticket, s.deadline_us, 7), Err(Error::Deadline));
    let mut p = Plan::new(7, AudioIova::new(4096, MAPPING_BYTES, AUDIO_SID).unwrap(), 1, 0, 50).unwrap();
    assert_eq!(p.next(50, 7), Err(Error::Deadline));
    let (mut p, s) = reach(Stage::ClockOn);
    p.published(s.ticket, 99, 7).unwrap();
    let b = reply(&s, 0x123, 0, &[]);
    for _ in 0..4096 {
        assert!(!p.accept(&b, 100, 7).unwrap())
    }
    assert_eq!(p.accept(&b, 100, 7), Err(Error::Deadline));
}
#[test]
fn exact_audio_iova_geometry_only_no_generic_sid_range_or_wrapped_address() {
    for (iova, n, sid) in [
        (0, MAPPING_BYTES, AUDIO_SID),
        (1, MAPPING_BYTES, AUDIO_SID),
        (0xfffff000, MAPPING_BYTES, AUDIO_SID),
        (4096, MAPPING_BYTES + 4096, AUDIO_SID),
        (4096, MAPPING_BYTES, 0x1820),
    ] {
        assert_eq!(AudioIova::new(iova, n, sid), Err(Error::Invalid));
    }
    assert!(Plan::new(0, AudioIova::new(4096, MAPPING_BYTES, AUDIO_SID).unwrap(), 1, 0, 100).is_err());
    assert!(Plan::new(1, AudioIova::new(4096, MAPPING_BYTES, AUDIO_SID).unwrap(), u32::MAX, 0, 100).is_err());
}
#[test]
fn fixed_pcm_exact_length_equal_channels_bounded_peak_fades_and_silence_padding_contract() {
    assert!(fill_pcm(&mut [0; 4]).is_err());
    let mut b = vec![0; PCM_BYTES];
    fill_pcm(&mut b).unwrap();
    let mut peak = 0;
    for (i, p) in b.chunks_exact(4).enumerate() {
        assert_eq!(&p[..2], &p[2..]);
        let v = i16::from_le_bytes(p[..2].try_into().unwrap());
        peak = peak.max(v.abs());
        assert!(v.abs() <= 32);
        if i == 0 || i == 4799 {
            assert_eq!(v, 0)
        }
    }
    assert_eq!(peak, 32);
    assert_eq!(b.len(), 4800 * 2 * 2);
}
