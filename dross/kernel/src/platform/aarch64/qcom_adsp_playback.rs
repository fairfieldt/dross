// SPDX-License-Identifier: GPL-2.0-only
//! Fixed LPASS FIFO and private PCM aperture. EL0 owns GLINK channel state
//! and APR sequencing. GPIO69 stays in reset even if EL0 stops or the DSP dies.
use super::*;
use crate::iommu;
use dross_abi::{adsp_playback as op, dma};
use qcom_audio::{
    adsp_glink::{Edge, Shared},
    playback_fence, tone,
};

const END_MARGIN_NS: u64 = 3_000_000_000;
const HEALTH_PERIOD_NS: u64 = 10_000_000;

pub(super) struct Playback {
    io: qcom_mss_smem::adsp::Glink,
    edge: Edge,
    // If the DSP never replies or the owner dies, no proof permits recycling
    // the IOVA, bank or pages. The enclosing session is retained until reset.
    domain: ManuallyDrop<iommu::SmmuDomain>,
    pcm: Arc<Memory>,
    deadline: u64,
    next_health: u64,
    transmitted: bool,
}

/// Only the running session, while handling its first muted BEGIN under its
/// transaction lock, can supply this proof to the private playback bank.
pub(crate) struct MutedPlaybackBank<'a> {
    session: &'a RunningSession,
    inner: &'a Inner,
}

impl MutedPlaybackBank<'_> {
    pub(crate) fn verify(&self) -> Result<(), Error> {
        let caller = crate::sched::try_current_process().ok_or(Error::AccessDenied)?;
        if !Arc::ptr_eq(&caller, &self.session.process) || caller.is_dying()
            || self.inner.phase != Phase::Published || self.inner.auth.is_none()
        {
            return Err(Error::AccessDenied);
        }
        self.session.check(self.inner)
    }
}

pub(crate) fn retained() -> Result<bool, Error> {
    let running = RETAINED.lock().clone();
    if let Some(running) = running {
        if let Ok(inner) = running.transaction() {
            if inner.playback.is_some() {
                super::super::qcom_speaker_amp::verify_muted_reset()?;
            }
        }
        return Ok(true);
    }
    Ok(super::super::qcom_adsp_prepare::retained())
}

impl RunningSession {
    pub(crate) fn playback(
        &self,
        process: &Arc<Process>,
        op: u64,
        arg: usize,
        input: &[u8],
    ) -> Result<(u64, Vec<u8>), Error> {
        if !Arc::ptr_eq(process, &self.process) || process.is_dying() {
            return Err(Error::AccessDenied);
        }
        let mut inner = self.transaction()?;
        if process.is_dying() {
            return Err(Error::AccessDenied);
        }
        let value = if op == op::BEGIN {
            self.begin_playback(&mut inner)?
        } else if op == op::FINISH {
            if inner.phase != Phase::Playback {
                return Err(Error::Busy);
            }
            // Keep the lease and DMA bank. A userspace completion is not an
            // independent witness of ADSP DMA retirement.
            inner.phase = Phase::PlaybackRetained;
            super::super::qcom_speaker_amp::verify_muted_reset()?;
            let state = inner.playback.as_ref().ok_or(Error::Busy)?;
            let fault = state.domain.wlan_fault_registers()?;
            crate::println!(
                "qcom-audio: SID 0x1821 CB{} FSR={:#x} FAR={:#x} GFSR={:#x}; retained",
                fault.bank,
                fault.fsr,
                fault.far,
                fault.gfsr
            );
            if fault.fsr & 0xc00001fe != 0 {
                return Err(Error::AccessDenied);
            }
            0
        } else {
            return self.playback_io(&mut inner, op, arg, input);
        };
        Ok((value, Vec::new()))
    }

    fn begin_playback(&self, inner: &mut Inner) -> Result<u64, Error> {
        if inner.phase != Phase::Published {
            return Err(Error::Busy);
        }
        self.check(inner)?;
        let started = crate::time::now_ns();
        let deadline = inner.custody.deadline()?.saturating_sub(END_MARGIN_NS);
        if deadline <= started {
            return Err(Error::TimedOut);
        }
        let result = (|| {
            // First physical effect: assert and read back reset. The fixture
            // has no operation that can release reset, mux I2S pads or use SE4.
            super::super::qcom_speaker_amp::hold_muted_reset()?;
            let peer = inner.edge.as_mut().ok_or(Error::Busy)?;
            let mut io = peer.glink_attach(&inner.custody)?;
            // Both stock images allocate items 478/479 before the host
            // attaches (results/oneplus-6/port-20261111/audio/tone-usb-2-console.log
            // and results/oneplus-6t/port-20261112/console-tone-2.log).
            // Published is the first host attach in this retained session.
            let mut edge = Edge::new(io.descriptor.offset, io.tx.offset).map_err(audio_error)?;
            edge.activate(&mut io).map_err(audio_error)?;

            let pcm = Arc::new(Memory::dma_noncached(tone::MAPPING_BYTES as u64)?);
            match iommu::register_adsp_audio() {
                Ok(_) | Err(Error::Busy) => {}
                Err(e) => return Err(e),
            }
            let domain = iommu::SmmuDomain::new_muted_adsp_audio(&MutedPlaybackBank { session: self, inner })?;
            // Pin even on partial map or failed verification.
            let domain = ManuallyDrop::new(domain);
            let _pinned = ManuallyDrop::new(pcm.clone());
            domain.map(
                pcm.clone(),
                0,
                tone::MAPPING_BYTES as u64,
                u64::from(tone::IOVA),
                dma::READ,
            )?;
            self.check(inner)?;
            inner.playback = Some(Playback {
                io,
                edge,
                domain,
                pcm,
                deadline,
                next_health: started,
                transmitted: false,
            });
            inner.phase = Phase::Playback;
            Ok(deadline)
        })();
        if result.is_err() {
            inner.custody.quarantine();
            inner.phase = Phase::Quarantined;
            self.quarantined.store(true, Ordering::Release);
        }
        result
    }

    fn playback_io(
        &self,
        inner: &mut Inner,
        op: u64,
        arg: usize,
        input: &[u8],
    ) -> Result<(u64, Vec<u8>), Error> {
        if inner.phase != Phase::Playback {
            return Err(Error::Busy);
        }
        let Inner {
            playback,
            custody,
            edge: peer,
            receiver,
            irqs,
            ..
        } = inner;
        let state = playback.as_mut().ok_or(Error::Busy)?;
        let irqs = irqs.as_ref().ok_or(Error::Busy)?;
        let peer = peer.as_mut().ok_or(Error::Busy)?;
        let now = crate::time::now_ns();
        if now >= state.deadline {
            return Err(Error::TimedOut);
        }
        custody.verify_mapping_window()?;
        irqs.watchdog_quiet()?;
        if now >= state.next_health {
            match peer.snapshot(custody) {
                Ok(snapshot) => {
                    let effects = receiver
                        .as_mut()
                        .ok_or(Error::Busy)?
                        .observe(1, snapshot, peer.flags())
                        .map_err(|_| Error::AccessDenied)?;
                    if effects.restart {
                        return Err(Error::PeerClosed);
                    }
                    if let Some(flags) = effects.ack_flags {
                        peer.acknowledge(custody, flags)?;
                    }
                    state.next_health = now.saturating_add(HEALTH_PERIOD_NS);
                }
                // A busy SMEM snapshot has no effect. Retry at the next call.
                Err(Error::Busy) => {}
                Err(e) => return Err(e),
            }
        }
        let Playback { edge, io, .. } = state;
        let value = match op {
            op::RX_CAPACITY => {
                if edge.rx().is_none() {
                    if let Some(item) = peer.glink_rx(custody, io)? {
                        edge.attach_rx(item.offset, item.size)
                            .map_err(audio_error)?;
                    }
                }
                edge.rx().map_or(0, |(_, size)| size as u64)
            }
            op::RX_AVAILABLE => edge.rx_available(io).map_err(audio_error)? as u64,
            op::RX_PEEK => {
                let bytes = edge.peek(io, 0, arg).map_err(audio_error)?;
                custody.verify_mapping_window()?;
                return Ok((0, bytes));
            }
            op::RX_CONSUME => {
                edge.consume(io, arg).map_err(audio_error)?;
                0
            }
            op::TX => {
                if !playback_fence::allows(input) {
                    return Err(Error::AccessDenied);
                }
                edge.write(io, input).map_err(audio_error)?;
                state.transmitted = true;
                0
            }
            op::TX_NOTIFY => {
                edge.read_notification(io).map_err(audio_error)?;
                0
            }
            op::RX_KICK => {
                io.kick().map_err(audio_error)?;
                0
            }
            op::PCM => {
                if state.transmitted
                    || !playback_fence::allows_pcm(input)
                    || arg
                        .checked_add(input.len())
                        .is_none_or(|n| n > tone::PCM_BYTES)
                {
                    return Err(Error::AccessDenied);
                }
                state.pcm.write(arg as u64, input)?;
                0
            }
            _ => return Err(Error::InvalidArgs),
        };
        custody.verify_mapping_window()?;
        Ok((value, Vec::new()))
    }
}
