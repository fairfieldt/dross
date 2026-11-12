// SPDX-License-Identifier: GPL-2.0-only
//! Fixed masked LPASS sources. No user IRQ, ACK, pending-clear or unmask path.
use alloc::vec::Vec;
use crate::irq::MaskedInterrupt;
use dross_abi::Error;
const WATCHDOG: u32 = 194;
const SMP2P: u32 = 190;
const GLINK: u32 = 188;
#[derive(Clone,Copy)]
pub(super) struct Admission { _private: () }
fn property(n: &fdt::node::FdtNode<'_, '_>, name: &str, value: &[u8]) -> bool { n.property(name).is_some_and(|p| p.value == value) }
fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, value: &[u32]) -> bool {
    n.property(name).is_some_and(|p| p.value.len() == value.len() * 4 && p.value.chunks_exact(4).zip(value).all(|(a,b)| a == b.to_be_bytes()))
}
pub(super) fn admit(tree: &fdt::Fdt<'_>) -> Result<Admission, Error> {
    let adsp = tree.find_node("/soc/qcom,lpass@17300000").ok_or(Error::NotSupported)?;
    let smp = tree.find_node("/soc/qcom,smp2p-adsp@1799000c").ok_or(Error::NotSupported)?;
    let glink = tree.find_node("/soc/qcom,glink-smem-native-xprt-adsp@86000000").ok_or(Error::NotSupported)?;
    let inbound = tree.find_node("/soc/qcom,smp2pgpio-ssr-smp2p-2-in").ok_or(Error::NotSupported)?;
    let outbound = tree.find_node("/soc/qcom,smp2pgpio-ssr-smp2p-2-out").ok_or(Error::NotSupported)?;
    let input = inbound.property("phandle").and_then(|p| p.as_usize()).and_then(|n| u32::try_from(n).ok()).filter(|&n| n != 0).ok_or(Error::NotSupported)?;
    let output = outbound.property("phandle").and_then(|p| p.as_usize()).and_then(|n| u32::try_from(n).ok()).filter(|&n| n != 0).ok_or(Error::NotSupported)?;
    if input==output || !cells(&inbound,"#gpio-cells",&[2]) || !cells(&outbound,"#gpio-cells",&[2]) || !property(&inbound,"gpio-controller",b"") || !property(&outbound,"gpio-controller",b"") || !property(&inbound,"interrupt-controller",b"") || !cells(&inbound,"#interrupt-cells",&[2]) || !cells(&adsp,"interrupts",&[0,162,1]) || !cells(&adsp,"reg",&[0x17300000,0x100])
        || !cells(&adsp,"qcom,gpio-err-fatal",&[input,0,0]) || !cells(&adsp,"qcom,gpio-err-ready",&[input,1,0])
        || !cells(&adsp,"qcom,gpio-proxy-unvote",&[input,2,0]) || !cells(&adsp,"qcom,gpio-stop-ack",&[input,3,0])
        || !cells(&adsp,"qcom,gpio-force-stop",&[output,0,0])
        || !property(&smp,"compatible",b"qcom,smp2p\0") || !cells(&smp,"reg",&[0x1799000c,4])
        || !cells(&smp,"qcom,remote-pid",&[2]) || !cells(&smp,"qcom,irq-bitmask",&[0x400]) || !cells(&smp,"interrupts",&[0,158,1])
        || !property(&glink,"compatible",b"qcom,glink-smem-native-xprt\0") || !property(&glink,"label",b"lpass\0")
        || !cells(&glink,"reg",&[0x86000000,0x200000,0x1799000c,4]) || !property(&glink,"reg-names",b"smem\0irq-reg-base\0")
        || !cells(&glink,"qcom,irq-mask",&[0x100]) || !cells(&glink,"interrupts",&[0,156,1])
        || !property(&inbound,"compatible",b"qcom,smp2pgpio\0") || !property(&inbound,"qcom,entry-name",b"slave-kernel\0")
        || !cells(&inbound,"qcom,remote-pid",&[2]) || !property(&inbound,"qcom,is-inbound",b"")
        || !property(&outbound,"compatible",b"qcom,smp2pgpio\0") || !property(&outbound,"qcom,entry-name",b"master-kernel\0")
        || !cells(&outbound,"qcom,remote-pid",&[2]) || outbound.property("qcom,is-inbound").is_some()
    { return Err(Error::NotSupported); }
    Ok(Admission { _private: () })
}
pub(super) struct Owned { sources: Vec<MaskedInterrupt> }
impl Owned {
    /// The same actual ADSP Start custody is checked before every effect. GIC
    /// quiet-claim rejects enabled/active/pending/foreign sources atomically at
    /// reservation; no inherited latch is cleared to manufacture freshness.
    pub(super) fn claim(_admission: &Admission, verify: impl Fn() -> Result<(), Error>) -> Result<Self, Error> {
        let mut sources = Vec::new();
        sources.try_reserve_exact(3).map_err(|_| Error::NoMemory)?;
        for source in [WATCHDOG, SMP2P, GLINK] {
            verify()?;
            let owner = MaskedInterrupt::claim_quiet(source, &verify)?;
            verify()?;
            owner.configure_owned_edge()?;
            if owner.pending()? { return Err(Error::Busy); }
            sources.push(owner);
        }
        let owned = Self { sources };
        owned.verify_masked()?;
        verify()?;
        Ok(owned)
    }
    pub(super) fn verify_masked(&self) -> Result<(), Error> {
        if self.sources.len() != 3 { return Err(Error::AccessDenied); }
        for source in &self.sources { source.verify_disabled()?; }
        Ok(())
    }
    pub(super) fn watchdog_quiet(&self) -> Result<(), Error> {
        self.verify_masked()?;
        if self.sources[0].pending()? { Err(Error::Busy) } else { Ok(()) }
    }
    pub(super) fn pending_snapshot(&self) -> Result<[bool;3], Error> {
        self.verify_masked()?;
        Ok([self.sources[0].pending()?, self.sources[1].pending()?, self.sources[2].pending()?])
    }
}
// MaskedInterrupt has no Drop-unbind/ACK. Bindings remain occupied on every
// partial claim failure; the native session retains successful owners to reset.
