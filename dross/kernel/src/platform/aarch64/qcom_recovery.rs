//! Fixed SCM discovery and reset preparation for matching OnePlus R11 firmware.
//! Frames are verified against the installed stock kernel binary in
//! results/oneplus-6/port-20261111/wifi/stock-reset-binary.json.
//! A software deadline cannot bound one synchronous secure instruction.
use core::arch::asm;

#[derive(Clone, Copy, Debug)]
enum Observation {
    Convention,
    DownloadAvailability,
    DownloadState,
    DisableDownload,
    WriteDownloadZero,
    DisableSdi,
}
impl Observation {
    fn frame(&self) -> [u64; 8] {
        match self {
            // Stock R11 queries the availability of the FAST, 32-bit function.
            Self::Convention => [0xc2000601, 1, 0x82000601, 0, 0, 0, 0, 0],
            // R11 scm_is_call_available(BOOT, DLOAD_CMD), after SMC64 discovery.
            Self::DownloadAvailability => [0x42000601, 1, 0x02000110, 0, 0, 0, 0, 0],
            // Exact tcsr-boot-misc-detect resource in the stock restart node.
            Self::DownloadState => [0xc2000501, 1, 0x01fd3000, 0, 0, 0, 0, 0],
            Self::DisableDownload => [0xc2000110, 2, 0, 0, 0, 0, 0, 0],
            // R11's selected fallback when BOOT/DLOAD is not available. The
            // address and zero value are fixed, never caller-supplied IO access.
            Self::WriteDownloadZero => [0xc2000502, 2, 0x01fd3000, 0, 0, 0, 0, 0],
            Self::DisableSdi => [0xc2000109, 2, 1, 0, 0, 0, 0, 0],
        }
    }
}

fn observe(request: Observation) -> Result<[u64; 8], &'static str> {
    let original = request.frame();
    let mut registers = original;
    let deadline = crate::time::now_ns().saturating_add(250_000_000);
    for _ in 0..16 {
        if crate::time::now_ns() >= deadline { return Err("continuation deadline"); }
        unsafe {
            asm!("dsb sy", "smc #0", "dsb sy",
                inlateout("x0") registers[0], inlateout("x1") registers[1],
                inlateout("x2") registers[2], inlateout("x3") registers[3],
                inlateout("x4") registers[4], inlateout("x5") registers[5],
                inlateout("x6") registers[6], inlateout("x7") registers[7],
                clobber_abi("C"), options(nostack));
        }
        if registers[0] != 1 { return Ok(registers); }
        // Linux resumes interrupted calls with the original arguments and the
        // firmware's continuation token. Never turn this into a fresh request.
        let token = registers[6];
        registers = original;
        registers[0] = 1;
        registers[6] = token;
    }
    Err("continuation limit")
}

fn definitive(status: u64) -> bool {
    status == 0 || matches!(status as i64, -5..=-1 | -12)
}

fn restart_admitted(fdt: &fdt::Fdt<'_>) -> bool {
    fdt.all_nodes().any(|n|
        n.compatible().is_some_and(|c| c.all().any(|s| s == "qcom,pshold"))
        && n.reg().is_some_and(|mut r| {
            r.next().is_some_and(|r| r.starting_address as u64 == 0x0c264000 && r.size == Some(4))
                && r.next().is_some_and(|r| r.starting_address as u64 == 0x01fd3000 && r.size == Some(4))
        })
        && n.property("reg-names").is_some_and(|p|
            p.value == b"pshold-base\0tcsr-boot-misc-detect\0"))
}

/// Opaque admission for the exact reviewed stock reset resources. No FDT,
/// caller-selected physical address or readiness boolean survives admission.
pub(super) struct ResetPlatform(());
impl ResetPlatform{
    pub(super) fn admit(fdt:&fdt::Fdt<'_>)->Option<Self>{
        if fdt.root().compatible().all().any(|s|s=="qcom,sdm845")&&restart_admitted(fdt){Some(Self(()))}else{None}
    }
}

/// Acknowledges only the exact stock setters and zero TCSR readback. There is
/// no sourced SDI getter; successful physical bite recovery is a separate gate.
pub(super) struct ResetPrepared(());

pub(super) fn prepare_reset(fdt: &fdt::Fdt<'_>) -> Result<ResetPrepared, &'static str> {
    let platform=ResetPlatform::admit(fdt).ok_or("stock restart resource unavailable")?;
    prepare_reset_admitted(&platform)
}

pub(super) fn prepare_reset_admitted(_platform:&ResetPlatform)->Result<ResetPrepared,&'static str>{
    let serial = super::qcom_scm::Serialization::acquire().map_err(|_| "SCM ownership unavailable")?;
    let mut known = true;
    let result = (|| {
        // Before each instruction, uncertainty owns the lane. Only a returned
        // definitive transport result permits release, including after errors.
        let mut call = |request| {
            known = false;
            crate::println!("qcom-recovery: reset preparation {:?}",request);
            let r = observe(request)?;
            known = definitive(r[0]);
            crate::println!("qcom-recovery: {:?} a0={:016x} a1={:016x} a2={:016x}",
                request,r[0],r[1],r[2]);
            if r[0] != 0 { return Err("reset preparation transport failed"); }
            Ok(r)
        };
        if call(Observation::Convention)?[1] != 1 { return Err("stock SMC64 unavailable"); }
        let available = call(Observation::DownloadAvailability)?;
        // Match the stock int return conversion and positive availability test.
        // Choose the method before mutation; never try an unverified variant
        // after a failed setter or an uncertain transport result.
        let method = if available[1] as u32 as i32 > 0 {
            Observation::DisableDownload
        } else {
            Observation::WriteDownloadZero
        };
        crate::println!("qcom-recovery: DLOAD method {:?}",method);
        let r = call(method)?;
        crate::println!("qcom-recovery: DLOAD disable transport=0 result={:016x}",r[1]);
        let r = call(Observation::DownloadState)?;
        crate::println!("qcom-recovery: DLOAD readback transport=0 raw={:016x}",r[1]);
        if r[1] as u32 != 0 { return Err("DLOAD readback is not zero"); }
        let r = call(Observation::DisableSdi)?;
        crate::println!("qcom-recovery: SDI disable transport=0 result={:016x}; no SDI getter",r[1]);
        let r = call(Observation::DownloadState)?;
        crate::println!("qcom-recovery: final TCSR transport=0 raw={:016x}",r[1]);
        if r[1] as u32 != 0 { return Err("final DLOAD readback is not zero"); }
        Ok(ResetPrepared(()))
    })();
    if known {
        // SAFETY: all issued frames returned definitive transport outcomes;
        // neither setter publishes memory or starts a firmware/DMA lifecycle.
        unsafe { serial.release_definitive(); }
    } else {
        crate::println!("qcom-recovery: reset preparation uncertain; SCM quarantined");
    }
    result
}

pub(super) fn inventory_if_requested(fdt: &fdt::Fdt<'_>) {
    if !fdt.find_node("/chosen").is_some_and(|n|
        n.property("dross,recovery-inventory").is_some_and(|p| p.value.is_empty())) {
        return;
    }
    if fdt.find_node("/chosen").is_some_and(|n|n.property("dross,native-probe-watchdog").is_some()||n.property("dross,deadline-guard").is_some()){
        crate::println!("qcom-recovery: conflicting finite watchdog mode");return;
    }
    // A boot-image request cannot expand either the function IDs or IO address.
    // Require the exact stock resource before issuing even the fixed IO read.
    if !restart_admitted(fdt) {
        crate::println!("qcom-recovery: stock restart resource unavailable");
        return;
    }
    // Shared with PAS and protected VMID operations. Dropping this guard after
    // an unknown return or interrupted deadline deliberately blocks new SCM work.
    let serial = match super::qcom_scm::Serialization::acquire() {
        Ok(serial) => serial,
        Err(_) => { crate::println!("qcom-recovery: SCM ownership unavailable"); return; }
    };
    let convention = match observe(Observation::Convention) {
        Ok(r) => r,
        Err(e) => { crate::println!("qcom-recovery: convention probe {}; SCM quarantined",e); return; }
    };
    crate::println!("qcom-recovery: stock probe a0={:016x} a1={:016x} a2={:016x}",
        convention[0],convention[1],convention[2]);
    if convention[0] != 0 || convention[1] != 1 {
        if definitive(convention[0]) {
            // SAFETY: the only issued operation returned a definitive transport
            // result; no metadata, power operation, or continuation remains.
            unsafe { serial.release_definitive(); }
        } else {
            crate::println!("qcom-recovery: unknown probe status; SCM quarantined");
        }
        return;
    }
    match observe(Observation::DownloadState) {
        Ok(r) => {
            if r[0] == 0 {
                crate::println!("qcom-recovery: read-only TCSR transport=0 value={:016x}",r[1]);
            } else {
                crate::println!("qcom-recovery: TCSR transport={:016x}; value unverified",r[0]);
            }
            if definitive(r[0]) {
                // SAFETY: both read-only operations have definitive transport
                // outcomes and neither exposes metadata or starts firmware.
                unsafe { serial.release_definitive(); }
            } else {
                crate::println!("qcom-recovery: unknown IO status; SCM quarantined");
            }
        }
        Err(e) => crate::println!("qcom-recovery: TCSR observation {}; SCM quarantined",e),
    }
    crate::println!("qcom-recovery: no watchdog or download-state writes");
}
