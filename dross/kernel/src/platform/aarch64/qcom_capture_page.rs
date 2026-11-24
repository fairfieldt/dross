// SPDX-License-Identifier: GPL-2.0-only
//! Commission one real non-executable private DMA page; no fallback, samples,
//! file endpoint or arbitrary writer. The SMMU page and bank stay pinned until
//! reset even on an ambiguous DSP acknowledgement. Only MAP and UNMAP here.
use super::*;
use qcom_audio::{
    Error as E, Result as R, adsp_glink::Shared, apr::Transport, capture_session as cs,
};
struct Hardware<'a, S, F> {
    probe: &'a mut Probe,
    window: &'a mut S,
    page: Arc<Memory>,
    guard: F,
    next: u32,
    #[cfg(feature = "enchilada-wake-peer")]
    peer: Option<&'a mut super::wake_peer::Peer>,
    #[cfg(feature = "enchilada-bottom-meter")]
    bank: &'a crate::iommu::SmmuDomain,
    #[cfg(feature = "enchilada-bottom-meter")]
    live_pin: Option<&'a crate::board::qcom_codec_deadline::Lease>,
    #[cfg(feature = "enchilada-bottom-meter")]
    measured: (u8, i8, i8, i8),
}
impl<S: Shared, F: Fn() -> Result<(), Error>> Transport for Hardware<'_, S, F> {
    fn now_us(&self) -> u64 {
        crate::time::now_ns() / 1000
    }
    fn send(&mut self, packet: &[u8], until: u64) -> R<()> {
        use cs::Endpoint;
        self.live()?;
        let now = self.now_us();
        if now >= until {
            return Err(E::Timeout);
        }
        #[cfg(feature = "enchilada-graph-check")]
        {
            let h = qcom_audio::apr::Header::parse(packet)?;
            if h.opcode != qcom_audio::capture_stream::READ {
                crate::println!(
                    "qcom-capture: APR op={:#x} src={:#x} dst={:#x} tok={:#x}",
                    h.opcode,
                    h.source_port,
                    h.destination_port,
                    h.token
                );
            }
        }
        self.probe.send(self.window, packet, now)
    }
    fn receive(&mut self, out: &mut [u8], until: u64) -> R<Option<usize>> {
        use cs::Endpoint;
        self.live()?;
        let now = self.now_us();
        if now >= until {
            return Err(E::Timeout);
        }
        if let Some(p) = self.probe.poll(self.window, now)? {
            out.get_mut(..p.len())
                .ok_or(E::Malformed)?
                .copy_from_slice(&p);
            Ok(Some(p.len()))
        } else {
            Ok(None)
        }
    }
}
impl<S: Shared, F: Fn() -> Result<(), Error>> cs::Endpoint for Hardware<'_, S, F> {
    fn live(&self) -> R<()> {
        #[cfg(feature = "enchilada-bottom-meter")]
        if let Some(l) = self.live_pin {
            l.check().map_err(|_| E::Poisoned)?
        }
        (self.guard)().map_err(|_| E::Poisoned)
    }
    fn token(&mut self) -> R<u32> {
        self.next = self.next.checked_add(1).ok_or(E::Busy)?;
        Ok(self.next)
    }
    fn wipe(&mut self) -> R<()> {
        self.live()?;
        self.page.write(0, &[0; 4096]).map_err(|_| E::Readback)?;
        crate::dma_noncached::barrier();
        Ok(())
    }
    fn fault(&mut self) {
        #[cfg(feature = "enchilada-bottom-meter")]
        if let Some(l) = self.live_pin {
            l.cutoff();
            let sealed = self.bank.seal_capture_page(&self.page).is_ok();
            crate::println!(
                "qcom-capture: fault cutoff, page revoked/erased={sealed}; quarantined until reboot"
            );
        }
    } // input is clamped; page never recycled even on uncertainty
    fn consume(
        &mut self,
        src: qcom_audio::capture_stream::Source,
        range: core::ops::Range<usize>,
    ) -> R<()> {
        #[cfg(feature = "enchilada-bottom-meter")]
        {
            self.live()?;
            if self.live_pin.is_none()
                || !matches!(src, qcom_audio::capture_stream::Source::BuiltIn)
                || range.len() != 1920
                || range.end > 4096
            {
                return Err(E::Invalid);
            }
            let mut period = [0; 1920];
            let rd = self.page.read(range.start as u64, &mut period);
            // No audio in IPC queues: the decoder sees only the current CPU shadow page.
            // Erase the working block on *all* paths, even if the decoder dies or the deadline fires.
            #[cfg(feature = "enchilada-wake-peer")]
            let fed = if rd.is_ok() {
                self.peer
                    .as_deref_mut()
                    .ok_or(E::Invalid)
                    .and_then(|p| p.period(&period).map_err(|_| E::Poisoned))
            } else {
                Err(E::Readback)
            };
            let level = qcom_audio::meter::block(&mut period)?;
            #[cfg(feature = "enchilada-wake-peer")]
            fed?;
            rd.map_err(|_| E::Readback)?;
            self.live()?;
            self.measured.0 = self.measured.0.checked_add(1).ok_or(E::Invalid)?;
            self.measured.1 = self.measured.1.max(level.peak_dbfs);
            self.measured.2 = self.measured.2.max(level.rms_dbfs);
            self.measured.3 = self.measured.3.max(level.ac_rms_dbfs);
            Ok(())
        }
        #[cfg(not(feature = "enchilada-bottom-meter"))]
        {
            let _ = (src, range);
            Err(E::Unsupported)
        }
    }
}
pub(super) fn qualify<S: Shared>(
    probe: &mut Probe,
    window: &mut S,
    end: u64,
    guard: impl Fn() -> Result<(), Error>,
) -> Result<(), Error> {
    guard()?;
    match crate::iommu::register_adsp_audio() {
        Ok(_) | Err(Error::Busy) => {}
        Err(e) => return Err(e),
    }
    let bank = ManuallyDrop::new(crate::iommu::SmmuDomain::new_adsp_audio()?);
    let page = Arc::new(Memory::dma_noncached(4096)?);
    let _pin = ManuallyDrop::new(page.clone());
    page.write(0, &[0; 4096])?;
    crate::dma_noncached::barrier();
    bank.map(
        page.clone(),
        0,
        4096,
        cs::IOVA.into(),
        dross_abi::dma::READ | dross_abi::dma::WRITE,
    )?;
    guard()?;
    let mut io = Hardware {
        probe,
        window,
        page,
        guard,
        next: 0x22000,
        #[cfg(feature = "enchilada-wake-peer")]
        peer: None,
        #[cfg(feature = "enchilada-bottom-meter")]
        bank: &bank,
        #[cfg(feature = "enchilada-bottom-meter")]
        live_pin: None,
        #[cfg(feature = "enchilada-bottom-meter")]
        measured: (0, -96, -96, -96),
    };
    let until = (end / 1000).min(io.now_us() + 500_000);
    let mut session = cs::Session::new(&mut io, cs::Input::Bottom, until).map_err(audio_error)?;
    session.qualify_page().map_err(|e| {
        crate::println!("qcom-capture: fixed page failed {e:?}");
        audio_error(e)
    })?;
    crate::println!(
        "qcom-capture: PASS SID 0x1821 one NC 4KiB page MAP/wipe/UNMAP, no stream or READ"
    );
    #[cfg(feature = "enchilada-graph-check")]
    {
        drop(session);
        let until = (end / 1000).min(io.now_us() + 1_000_000);
        let pin = crate::mem::map_mmio(0x03940000, 4096);
        let held = || {
            qcom_audio::enchilada_off::reset_observed_low(
                dross_abi::io::read32(pin),
                dross_abi::io::read32(pin + 4),
            )
        };
        if !held() {
            return Err(Error::AccessDenied);
        }
        let mut graph = cs::Session::new(&mut io, cs::Input::Bottom, until).map_err(audio_error)?;
        graph.open().and_then(|()| graph.close()).map_err(|e| {
            crate::println!("qcom-capture: silent graph refused {e:?}");
            audio_error(e)
        })?;
        if !held() {
            return Err(Error::AccessDenied);
        }
        crate::println!(
            "qcom-capture: PASS silent ASM/ADM graph opened/routed/ran/closed, WCD held in reset throughout; no READ"
        );
    }
    Ok(())
}

#[cfg(feature = "enchilada-bottom-meter")]
pub(super) fn level<S: Shared>(
    probe: &mut Probe,
    window: &mut S,
    end: u64,
    lease: &crate::board::qcom_codec_deadline::Lease,
    guard: impl Fn() -> Result<(), Error>,
    #[cfg(feature = "enchilada-wake-peer")] peer: &mut super::wake_peer::Peer,
) -> Result<(), Error> {
    let check = || {
        lease.check()?;
        guard()
    };
    check()?;
    match crate::iommu::register_adsp_audio() {
        Ok(_) | Err(Error::Busy) => {}
        Err(e) => return Err(e),
    }
    let bank = ManuallyDrop::new(crate::iommu::SmmuDomain::new_adsp_audio()?);
    let page = Arc::new(Memory::dma_noncached(4096)?);
    let _pin = ManuallyDrop::new(page.clone());
    page.write(0, &[0; 4096])?;
    crate::dma_noncached::barrier();
    bank.map(
        page.clone(),
        0,
        4096,
        cs::IOVA.into(),
        dross_abi::dma::READ | dross_abi::dma::WRITE,
    )?;
    let config = qcom_audio::capture_stream::bottom_afe_config(0x23000).map_err(audio_error)?;
    let start = qcom_audio::capture_stream::bottom_afe_run(0x23001, true).map_err(audio_error)?;
    let stop = qcom_audio::capture_stream::bottom_afe_run(0x23002, false).map_err(audio_error)?;
    for p in [config.as_slice(), start.as_slice()] {
        let status = super::capture_basic(probe, window, p, end, &check)?;
        if status != 0 {
            crate::println!("qcom-capture: bottom AFE refused status={status}");
            return Err(Error::NotSupported);
        }
    }
    let mut io = Hardware {
        probe,
        window,
        page,
        guard: &check,
        next: 0x24000,
        #[cfg(feature = "enchilada-wake-peer")]
        peer: Some(peer),
        bank: &bank,
        live_pin: Some(lease),
        measured: (0, -96, -96, -96),
    };
    let until = (end / 1000).min(
        io.now_us()
            + if cfg!(feature = "enchilada-wake-browser") {
                3_600_000
            } else if cfg!(feature = "enchilada-wake-peer") {
                1_450_000
            } else {
                900_000
            },
    );
    #[cfg(feature = "enchilada-wake-browser")]
    let mut graph = cs::Session::bottom_command(&mut io, until).map_err(audio_error)?;
    #[cfg(not(feature = "enchilada-wake-browser"))]
    let mut graph = cs::Session::new(&mut io, cs::Input::Bottom, until).map_err(audio_error)?;
    graph
        .open()
        .and_then(|()| {
            #[cfg(feature = "enchilada-wake-peer")]
            let periods = super::wake_peer::PERIODS;
            #[cfg(not(feature = "enchilada-wake-peer"))]
            let periods = 12;
            #[cfg(feature = "enchilada-wake-browser")]
            if !crate::log::command_prompt() {
                return Err(E::Poisoned);
            }
            for _ in 0..periods {
                graph.period()?
            }
            graph.close()
        })
        .map_err(|e| {
            crate::println!("qcom-capture: meter graph refused {e:?}");
            audio_error(e)
        })?;
    drop(graph);
    bank.seal_capture_page(&io.page)?;
    let (count, peak, rms, ac) = io.measured;
    drop(io);
    if super::capture_basic(probe, window, &stop, end, &check)? != 0 {
        return Err(Error::Busy);
    }
    crate::println!(
        "qcom-capture: {count} bottom periods (20ms x 48k), max peak={peak} rms={rms} AC-rms={ac} dBFS; erased, graph closed, AFE stopped"
    );
    Ok(())
}
