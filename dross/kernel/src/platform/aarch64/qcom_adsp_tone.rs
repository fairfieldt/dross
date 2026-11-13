// SPDX-License-Identifier: GPL-2.0-only
//! One 5 s, -12 dBFS speaker diagnostic tone over the apr_audio_svc channel that
//! core_state left open, inside the same ADSP lifecycle window.
//!
//! 1. Apps SMMU: a private bank for the ADSP's ASM stream 0x1821 (smmu_wlan.rs
//!    rules, beside the installed Apps/UFS domain of this process), one NC
//!    buffer with the whole tone, mapped read-only at IOVA 0x10000000; the
//!    ADSP sees it at 0x1_10000000 (q6asm-dai.c: address | (sid & 0xf) << 32).
//! 2. Amplifier: qcom_speaker_amp prepares the MAX98927 muted (speaker +3 dB,
//!    digital -2 dB), then the QUAT MI2S RX pads go to qua_mi2s.
//! 3. qcom_audio::tone's APR sequence (Linux q6dsp order): clock, AFE port,
//!    ASM map/open, ADM open/route, format, run, amplifier on, fifty 100 ms
//!    writes, EOS, amplifier off and reset low, then close everything.
//! 4. Pads back to their boot values. The ADSP keeps running for the reboot.
//!
//! Diagnostic (qcom_audio::speaker_diag): the I2S pads' input bits sampled
//! with the pads muxed and the clock off (`idle`), and pads plus the
//! amplifier's status registers with the AFE port running and the amplifier
//! still off (`before`), about 1 s into the tone, right after a write is
//! queued (`1s`), and after RENDERED_EOS with the amplifier still on
//! (`after`); then the SMMU fault registers and one `audio-verdict:` line.
//! All of it reads only.
//!
//! Bounds: 6.5 s at most and ending 3 s before the lifecycle guard, so init's
//! final sleep and reboot still come before the watchdog; with less than 6 s
//! left nothing starts. Every exit path,
//! including a dead APR channel or an ADSP crash, turns the amplifier off over
//! I2C (read back) and holds its reset low. Nothing is ever recorded or
//! captured: no TX port, no codec, no amplifier feedback.
use super::*;
use crate::iommu;
use dross_abi::dma;
use qcom_audio::{
    speaker_diag::{self, Pads, Snapshot},
    tone::{self, Action, Stage as ToneStage, Tone},
};
use super::super::qcom_speaker_amp as speaker;

// tone-3 (results/oneplus-6/port-20261111/tone-3): 67 ms to RUN, then 534 ms
// for 500 ms of tone; 5 s of tone needs about 5.5 s and starts with about
// 9.6 s of the lifecycle left.
const TONE_BUDGET_NS: u64 = 6_500_000_000;
const TONE_END_MARGIN_NS: u64 = 3_000_000_000;
const TONE_MIN_NS: u64 = 6_000_000_000;
/// The `1s` snapshot follows the queueing of this write (index from 0).
const SNAPSHOT_WRITE: u8 = 10;
/// SMMU FSR fault bits (TF..UUT, SS, MULTI) and GFSR fault bits (ICF..UUT, MULTI).
const FSR_FAULTS: u32 = 0xc000_01fe;
const GFSR_FAULTS: u32 = 0x8000_01ff;
const TONE_POLL_NS: u64 = 250_000;
const TONE_HEALTH_NS: u64 = 10_000_000;
const TONE_MAX_POLLS: u32 = 40_000;
const FIRST_TOKEN: u32 = 0x100;

fn kernel(e: qcom_audio::Error) -> Error {
    audio_error(e)
}
struct Faults<'a>(&'a iommu::SmmuDomain);
impl core::fmt::Display for Faults<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0.wlan_fault_registers() {
            Ok(r) => write!(
                f,
                "CB{} FSR={:08x} FAR={:x} FSYNR0={:08x} GFSR={:08x} GFAR={:x} GFSYNR0={:08x}",
                r.bank, r.fsr, r.far, r.fsynr0, r.gfsr, r.gfar, r.gfsynr0
            ),
            Err(e) => write!(f, "unreadable {e:?}"),
        }
    }
}

impl RunningSession {
    /// Once per Running, after core_state. Ok(0) means the tone was played and
    /// everything was closed with the amplifier off; any failure quarantines
    /// the session after the amplifier is off.
    pub(crate) fn speaker_tone(&self, process: &Arc<Process>) -> Result<u64, Error> {
        if !Arc::ptr_eq(process, &self.process) {
            return Err(Error::AccessDenied);
        }
        let mut inner = self.transaction()?;
        if inner.phase != Phase::Queried || inner.apr.is_none() {
            return Err(Error::Busy);
        }
        inner.phase = Phase::Tone;
        let started = crate::time::now_ns();
        let mut verdict = false;
        let result = self.tone(&mut *inner, process, started, &mut verdict);
        let after = ms(crate::time::now_ns().saturating_sub(started));
        match result {
            Ok(()) => {
                inner.phase = Phase::Played;
                crate::println!("phone-adsp-tonecheck: tone stage done in {after} ms");
                Ok(0)
            }
            Err(error) => {
                if !verdict {
                    crate::println!("audio-verdict: {}", speaker_diag::Verdict::NotPlayed);
                }
                inner.custody.quarantine();
                inner.phase = Phase::Quarantined;
                self.quarantined.store(true, Ordering::Release);
                Err(error)
            }
        }
    }
    fn tone(&self, inner: &mut Inner, process: &Arc<Process>, started: u64, verdict_printed: &mut bool) -> Result<(), Error> {
        self.check(inner)?;
        let deadline = inner.custody.deadline()?;
        let end = started.saturating_add(TONE_BUDGET_NS).min(deadline.saturating_sub(TONE_END_MARGIN_NS));
        if end < started.saturating_add(TONE_MIN_NS) {
            crate::println!("qcom-tone: FAIL lifecycle too short, {} ms left", ms(deadline.saturating_sub(started)));
            return Err(Error::TimedOut);
        }
        let Inner { custody, edge, irqs, receiver, apr, .. } = inner;
        let custody = &**custody;
        let edge = edge.as_mut().ok_or(Error::Busy)?;
        let irqs = irqs.as_ref().ok_or(Error::Busy)?;
        let receiver = receiver.as_mut().ok_or(Error::Busy)?;
        let (window, probe) = apr.as_mut().ok_or(Error::Busy)?;
        // Guard only: safe under the qcom_power registry lock the amplifier uses.
        let check = || custody.verify_mapping_window();
        // As RunningSession::check, over the disjoint borrows held here.
        let health = || -> Result<(), Error> {
            if self.quarantined.load(Ordering::Acquire) {
                return Err(Error::Busy);
            }
            custody.verify()?;
            irqs.watchdog_quiet()
        };

        // 1. SMMU bank and the PCM buffer.
        match iommu::register_adsp_audio() {
            Ok(_) | Err(Error::Busy) => {}
            Err(e) => {
                crate::println!("qcom-tone: FAIL SMMU registration {e:?}");
                return Err(e);
            }
        }
        let domain = ManuallyDrop::new(iommu::SmmuDomain::new_adsp_audio().inspect_err(|e| {
            crate::println!("qcom-tone: FAIL SMMU stream 0x1821 bank {e:?} (the Apps/UFS domain must be installed by this process)");
        })?);
        let memory = Arc::new(Memory::dma_noncached(tone::MAPPING_BYTES as u64)?);
        let _pinned = ManuallyDrop::new(memory.clone());
        // 940 KiB of tone, written 16 KiB at a time.
        const CHUNK: usize = 16 * 1024;
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(CHUNK).map_err(|_| Error::NoMemory)?;
        pcm.resize(CHUNK, 0);
        for offset in (0..tone::MAPPING_BYTES).step_by(CHUNK) {
            let piece = &mut pcm[..CHUNK.min(tone::MAPPING_BYTES - offset)];
            tone::pcm_at(offset, piece).map_err(kernel)?;
            memory.write(offset as u64, piece)?;
        }
        drop(pcm);
        domain.map(memory.clone(), 0, tone::MAPPING_BYTES as u64, u64::from(tone::IOVA), dma::READ).inspect_err(|e| {
            crate::println!("qcom-tone: FAIL PCM map {e:?}; {}", Faults(&domain));
        })?;
        crate::println!(
            "qcom-tone: SMMU stream 0x1821 {}; PCM {} bytes at {:#x}_{:08x}; lifecycle left {} ms",
            Faults(&domain),
            tone::MAPPING_BYTES,
            tone::ADDRESS_UPPER,
            tone::IOVA,
            ms(deadline.saturating_sub(crate::time::now_ns()))
        );
        health()?;

        // 2. Amplifier muted at the lowest gains, then the I2S pads.
        let prepared = speaker::prepare(process, &check);
        let prepared = match prepared {
            Ok(p) => p,
            Err(refusal) => {
                let off = speaker::shutdown(process, &check);
                crate::println!("qcom-tone: FAIL amplifier set-up {refusal}; amp off: {off}; nothing played");
                return Err(refusal.error);
            }
        };
        crate::println!(
            "qcom-tone: amp rev {:#04x} set up muted, speaker +3 dB, digital -2 dB, no feedback",
            prepared.revision
        );
        if let Err(e) = speaker::i2s_pads(true, &check) {
            let off = speaker::shutdown(process, &check);
            let _ = speaker::i2s_pads(false, &check);
            crate::println!("qcom-tone: FAIL QUAT MI2S pads {e:?}; amp off: {off}; nothing played");
            return Err(e);
        }
        // Read only: the pads' input bits and, if `amp`, the amplifier status.
        let snapshot = |name: &str, amp: bool| -> Option<Snapshot> {
            let (pads, took) = match speaker::sample_pads(&check) {
                Ok(p) => p,
                Err(e) => {
                    crate::println!("audio-diag {name}: pads unread {e:?}");
                    return None;
                }
            };
            crate::println!("audio-diag {name}: {} ({} us)", Pads(&pads), took / 1000);
            let amp = if amp {
                match speaker::diagnostic(&check) {
                    Ok(a) => {
                        crate::println!("audio-diag {name}: amp {a}");
                        Some(a)
                    }
                    Err(fault) => {
                        crate::println!("audio-diag {name}: amp unread: {fault}");
                        None
                    }
                }
            } else {
                None
            };
            Some(Snapshot { pads, amp })
        };
        snapshot("idle", false);
        let (mut play, mut last): (Option<Snapshot>, Option<Snapshot>) = (None, None);

        // 3. The APR sequence.
        let mut t = Tone::new(FIRST_TOKEN).map_err(kernel)?;
        let mut cause: Option<(&'static str, Error)> = None;
        let mut amp_off: Option<speaker::Off> = None;
        let mut amp_on_fault: Option<speaker::Fault> = None;
        let mut last_reply = None;
        let (mut polls, mut next_health) = (0u32, 0u64);
        let (mut run_at, mut eos_at) = (None, None);
        if let Err(e) = probe.extend_deadline(end / 1000) {
            cause = Some(("APR channel", kernel(e)));
        }
        while cause.is_none() && !t.done() {
            let now = crate::time::now_ns();
            let now_us = now / 1000;
            polls += 1;
            if now >= end || polls >= TONE_MAX_POLLS {
                cause = Some(("timed out", Error::TimedOut));
                break;
            }
            // No `?` from here to the end of the loop: every exit must reach
            // the amplifier shutdown below.
            match irqs.pending_snapshot() {
                Ok(pending) if pending[0] => {
                    cause = Some(("ADSP watchdog IRQ", Error::Busy));
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    cause = Some(("LPASS IRQ state", e));
                    break;
                }
            }
            if now >= next_health {
                next_health = now.saturating_add(TONE_HEALTH_NS);
                if let Err(e) = health() {
                    cause = Some(("custody", e));
                    break;
                }
                match edge.snapshot(custody) {
                    Ok(snapshot) => match receiver.observe(1, snapshot, edge.flags()) {
                        Ok(effects) => {
                            if effects.restart {
                                cause = Some(("ADSP restarted", Error::Busy));
                                break;
                            }
                            if let Some(flags) = effects.ack_flags {
                                if let Err(e) = edge.acknowledge(custody, flags) {
                                    cause = Some(("SMP2P acknowledge", e));
                                    break;
                                }
                            }
                        }
                        Err(_) => {
                            cause = Some(("ADSP fatal or item lost", Error::AccessDenied));
                            break;
                        }
                    },
                    Err(Error::Busy) => {}
                    Err(e) => {
                        cause = Some(("SMEM", e));
                        break;
                    }
                }
            }
            let amp_step = matches!(t.stage(), ToneStage::AmpOn | ToneStage::AmpOff);
            if probe.can_send() || amp_step {
                match t.next(now_us) {
                    Ok(Some(Action::Send(p))) => match probe.send(window, p.bytes(), now_us) {
                        Ok(()) => {
                            if let Err(e) = t.sent(now_us) {
                                cause = Some(("sequence", kernel(e)));
                            } else if t.stage() == ToneStage::Write && t.writes_done() == SNAPSHOT_WRITE && play.is_none() {
                                // A full 100 ms period is queued: time to read
                                // without starving the stream.
                                play = snapshot("1s", true);
                            }
                        }
                        Err(e) => {
                            cause = Some(("APR send", kernel(e)));
                            t.transport_lost(e);
                        }
                    },
                    Ok(Some(Action::AmpOn)) => {
                        run_at = Some(now);
                        // The ADSP has acknowledged every command up to RUN:
                        // the AFE port is started, so BCLK/LRCLK should be on 58/59.
                        crate::println!(
                            "qcom-tone: clock, QUAT I2S port, map {:#x}, stream, COPP {}, route, format, run acknowledged after {} ms; amp on next",
                            t.map_handle().unwrap_or(0),
                            t.copp().unwrap_or(0xffff),
                            ms(now.saturating_sub(started))
                        );
                        snapshot("before", true);
                        crate::println!(
                            "audio-diag: amp on at kernel +{} ms, {} ms of tone follow",
                            ms(crate::time::now_ns()),
                            tone::PCM_BYTES / 4 * 1000 / tone::RATE as usize
                        );
                        match speaker::enable(process, &check) {
                            Ok(on) => {
                                crate::println!(
                                    "qcom-tone: amp on, enables and gains read back after {} recoveries; raw status before {:02x?} after {:02x?}",
                                    on.retries, on.before, on.after
                                );
                                t.amplifier(Ok(()));
                            }
                            Err(fault) => {
                                amp_on_fault = Some(fault);
                                amp_off = Some(speaker::shutdown(process, &check));
                                // The real cause, not a mapped one: NACK vs read-back.
                                t.amplifier(Err(fault.error));
                            }
                        }
                    }
                    Ok(Some(Action::AmpOff)) => {
                        if t.amp_on() && last.is_none() {
                            // After RENDERED_EOS (or a failure while playing): the
                            // port still runs, the amplifier is still on.
                            last = snapshot("after", true);
                        }
                        let off = speaker::shutdown(process, &check);
                        if t.rendered() {
                            eos_at = Some(now);
                        }
                        t.amplifier(if off.safe() { Ok(()) } else { Err(qcom_audio::Error::Active) });
                        amp_off = Some(off);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        cause = Some(("sequence", kernel(e)));
                        break;
                    }
                }
            }
            for _ in 0..if cause.is_none() { 32 } else { 0 } {
                match probe.poll(window, now_us) {
                    Ok(Some(packet)) => {
                        last_reply = Some(apr::Raw::new(&packet, ms(now.saturating_sub(started))));
                        if let Err(e) = t.reply(&packet, now_us) {
                            cause = Some(("APR reply", kernel(e)));
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        cause = Some(("APR receive", kernel(e)));
                        t.transport_lost(e);
                        break;
                    }
                }
            }
            if cause.is_none() {
                if let Err(e) = t.tick(now_us) {
                    cause = Some(("sequence", kernel(e)));
                }
                pace_for(now, TONE_POLL_NS);
            }
        }

        // 4. Whatever happened: amplifier off and reset low, pads back.
        if amp_off.is_none_or(|o| !o.safe()) {
            let again = speaker::shutdown(process, &check);
            if amp_off.is_none() || again.safe() {
                amp_off = Some(again);
            }
        }
        let pads = speaker::i2s_pads(false, &check);
        let after = ms(crate::time::now_ns().saturating_sub(started));
        let safe = amp_off.is_some_and(|o| o.safe());
        let off = match amp_off {
            Some(o) if o.safe() => alloc::format!("amp off: {o}"),
            Some(o) => alloc::format!("AMP OFF NOT CONFIRMED: {o}"),
            None => alloc::string::String::from("AMP OFF NOT CONFIRMED"),
        };
        let (teardown, first) = t.cleanup_failures();
        let failure = t.failure();
        let played = failure.is_none() && t.rendered() && cause.is_none();
        if let (Some(run), Some(eos)) = (run_at, eos_at) {
            crate::println!(
                "qcom-tone: {} writes done and EOS rendered {} ms after amp on; ignored packets {}",
                t.writes_done(),
                ms(eos.saturating_sub(run)),
                t.ignored
            );
        }
        // The ADSP's reads of the PCM: a context fault on 0x1821, or a global
        // fault such as an unmatched stream, means it did not read the tone.
        let smmu = domain.wlan_fault_registers();
        let smmu_fault = smmu.as_ref().is_ok_and(|r| r.fsr & FSR_FAULTS != 0 || r.gfsr & GFSR_FAULTS != 0);
        match &smmu {
            Ok(r) => crate::println!(
                "audio-diag smmu: CB{} FSR={:08x} GFSR={:08x} GFSYNR0={:08x}",
                r.bank, r.fsr, r.gfsr, r.gfsynr0
            ),
            Err(e) => crate::println!("audio-diag smmu: unreadable {e:?}"),
        }
        let verdict = speaker_diag::verdict(played, smmu_fault, play.as_ref(), last.as_ref());
        *verdict_printed = true;
        if played && teardown == 0 && safe && pads.is_ok() && cause.is_none() {
            crate::println!(
                "qcom-tone: PASS {} ms 1 kHz at -12 dBFS; {off}; stream, map, COPP, port and clock closed; {after} ms",
                tone::PCM_BYTES / 4 * 1000 / tone::RATE as usize
            );
            crate::println!("audio-verdict: {verdict}");
            return Ok(());
        }
        if let Some(fault) = amp_on_fault {
            crate::println!("qcom-tone: amp on failed: {fault}");
        }
        if let Some(r) = last_reply {
            crate::println!("qcom-tone: last reply at {} ms: {}", r.at_us, tone::Described(r.bytes()));
            crate::println!("qcom-tone: last reply {} bytes: {}", r.len, Hex(r.bytes()));
        }
        crate::println!("qcom-tone: smmu {}", Faults(&domain));
        let at = match failure {
            Some(f) if f.stage == ToneStage::Write => alloc::format!("{:?} {:?} (write {})", f.error, f.stage, f.write),
            Some(f) => alloc::format!("{:?} at {:?}", f.error, f.stage),
            None => alloc::format!("at {:?}", t.stage()),
        };
        let cleanup = match first {
            Some(f) => alloc::format!("teardown failures {teardown} (first {:?} at {:?})", f.error, f.stage),
            None => alloc::format!("teardown failures {teardown}"),
        };
        match cause {
            Some((what, e)) => crate::println!(
                "qcom-tone: FAIL {what} {e:?}, tone {at}, played={}; {off}; {cleanup}; pads {pads:?}; {after} ms",
                played as u8
            ),
            None => crate::println!(
                "qcom-tone: FAIL tone {at}, played={}; {off}; {cleanup}; pads {pads:?}; {after} ms",
                played as u8
            ),
        }
        crate::println!("audio-verdict: {verdict}");
        Err(match (cause, failure) {
            (Some((_, e)), _) => e,
            (None, Some(f)) => kernel(f.error),
            (None, None) => Error::Busy,
        })
    }
}
