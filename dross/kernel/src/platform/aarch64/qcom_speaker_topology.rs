// SPDX-License-Identifier: GPL-2.0-only
//! Identify the stock amplifier from SE4 and TLMM metadata without touching either.
use dross_abi::Error;
use qcom_audio::{speaker_bus::Amp, tfa9894};
pub(super) const SE4_BASE: u64 = 0x890000;

fn cells(n: &fdt::node::FdtNode<'_, '_>, name: &str, v: &[u32]) -> bool {
    n.property(name)
        .is_some_and(|p| p.value.len() == v.len() * 4 && p.value.chunks_exact(4).zip(v).all(|(a, b)| a == b.to_be_bytes()))
}
fn compatible(n: &fdt::node::FdtNode<'_, '_>, name: &str) -> bool {
    n.compatible().is_some_and(|c| c.all().any(|s| s == name))
}
fn enabled(n: &fdt::node::FdtNode<'_, '_>) -> bool {
    matches!(n.property("status").and_then(|p| p.as_str()), None | Some("ok" | "okay"))
}
fn phandle(tree: &fdt::Fdt<'_>, n: &fdt::node::FdtNode<'_, '_>) -> Result<u32, Error> {
    let id = n
        .property("phandle")
        .and_then(|p| p.as_usize())
        .filter(|v| *v != 0 && *v <= u32::MAX as usize)
        .ok_or(Error::NotSupported)? as u32;
    if tree.all_nodes().filter(|n| cells(n, "phandle", &[id])).count() != 1 {
        return Err(Error::NotSupported);
    }
    Ok(id)
}
/// The stock maxim,max98927L@3a node: mono mode, reset GPIO69, no supply.
fn max98927_node(amp: &fdt::node::FdtNode<'_, '_>, tid: u32) -> bool {
    amp.name == "max98927@3a"
        && compatible(amp, "maxim,max98927L")
        && cells(amp, "reg", &[0x3a])
        && cells(amp, "mono_stereo_mode", &[0])
        && cells(amp, "maxim,98927-reset-gpio", &[tid, 69, 0])
        && !amp.properties().any(|p| {
            !matches!(p.name, "status" | "maxim,98927-reset-gpio" | "mono_stereo_mode" | "reg" | "compatible" | "phandle" | "linux,phandle")
        })
}
/// The stock nxp,tfa9894 tfa98xx@34 node: reset GPIO69, default (high) reset
/// polarity, no IRQ GPIO or supply.
fn tfa9894_node(amp: &fdt::node::FdtNode<'_, '_>, tid: u32) -> bool {
    amp.name == "tfa98xx@34"
        && compatible(amp, "nxp,tfa9894")
        && cells(amp, "reg", &[u32::from(tfa9894::ADDRESS)])
        && cells(amp, "reset-gpio", &[tid, tfa9894::RESET_GPIO, 0])
        && !amp.properties().any(|p| !matches!(p.name, "status" | "reset-gpio" | "reg" | "compatible" | "phandle" | "linux,phandle"))
}
/// The handed FDT's stock nodes: SDM845 v2 TLMM and GENI4 I2C with either
/// (OnePlus 6) exactly one enabled max98927@3a, or (6T, DTBO entry 21) an
/// enabled tfa98xx@34 beside a disabled max98927@3a.
pub(super) fn amplifier(tree: &fdt::Fdt<'_>) -> Result<Amp, Error> {
    let get = |p| tree.find_node(p).ok_or(Error::NotSupported);
    let root = get("/")?;
    let se = get("/soc/i2c@890000")?;
    let tlmm = get("/soc/pinctrl@03400000")?;
    let tid = phandle(tree, &tlmm)?;
    if !compatible(&root, "qcom,sdm845")
        || !compatible(&se, "qcom,i2c-geni")
        || !enabled(&se)
        || !cells(&se, "reg", &[SE4_BASE as u32, 0x4000])
        || !cells(&se, "interrupts", &[0, 605, 0])
        || !compatible(&tlmm, "qcom,sdm845-pinctrl-v2")
        || !cells(&tlmm, "reg", &[0x3400000, 0xc00000, 0x179900f0, 0x60])
    {
        return Err(Error::NotSupported);
    }
    let children: alloc::vec::Vec<_> = se.children().collect();
    let amp = match children.as_slice() {
        [max] if max98927_node(max, tid) && enabled(max) => Amp::Max98927,
        [a, b] => {
            let (tfa, max) = if a.name == "tfa98xx@34" { (a, b) } else { (b, a) };
            if !(tfa9894_node(tfa, tid) && enabled(tfa) && max98927_node(max, tid) && !enabled(max)) {
                return Err(Error::NotSupported);
            }
            Amp::Tfa9894
        }
        _ => return Err(Error::NotSupported),
    };
    Ok(amp)
}

/// Q's stock entry 21 explicitly sets both statuses. A missing or malformed
/// property cannot identify this additional PAS firmware variant.
pub(super) fn fajita_q(tree: &fdt::Fdt<'_>) -> bool {
    let status = |path| tree.find_node(path).and_then(|n| n.property("status")).map(|p| p.value);
    matches!(status("/soc/i2c@890000/tfa98xx@34"), Some(b"ok\0" | b"okay\0"))
        && status("/soc/i2c@890000/max98927@3a") == Some(&b"disabled\0"[..])
        && amplifier(tree) == Ok(Amp::Tfa9894)
}
