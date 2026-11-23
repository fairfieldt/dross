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
            crate::println!(
                "qcom-capture: APR op={:#x} src={:#x} dst={:#x} tok={:#x}",
                h.opcode,
                h.source_port,
                h.destination_port,
                h.token
            );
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
    fn fault(&mut self) {} // input is clamped; page never recycled even on uncertainty
    fn consume(
        &mut self,
        _: qcom_audio::capture_stream::Source,
        _: core::ops::Range<usize>,
    ) -> R<()> {
        Err(E::Unsupported)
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
