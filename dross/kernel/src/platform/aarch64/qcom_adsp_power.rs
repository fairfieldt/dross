// SPDX-License-Identifier: GPL-2.0-only
//! Fixed ADSP power-only profile. No PAS, DSP/SMEM/firmware or IRQ operation.
use dross_abi::Error;
use qcom_audio::power::Plan;
use qcom_mss::qmp::Load;
use qcom_platform::{self as common, Registers, cmd_db::Database, rpmh::Rsc};
use super::{qcom_aop, qcom_power::OperationGuard};

fn property(node:&fdt::node::FdtNode<'_,'_>,name:&str,bytes:&[u8])->bool {
    node.property(name).is_some_and(|p|p.value==bytes)
}
fn cells(node:&fdt::node::FdtNode<'_,'_>,name:&str,values:&[u32])->bool {
    node.property(name).is_some_and(|p|p.value.len()==values.len()*4
        &&p.value.chunks_exact(4).zip(values).all(|(a,b)|a==b.to_be_bytes()))
}
/// Pure exact board/provider metadata. No register, reservation or mailbox data
/// is accessed here; notably the ADSP17300000 region is never mapped.
pub(super) fn register(tree:&fdt::Fdt<'_>)->Result<(),Error> {
    #[cfg(feature="enchilada-codec-census")]
    {let r=tree.find_node("/regulator-pm8998-s4").ok_or(Error::NotSupported)?;
     if !property(&r,"compatible",b"qcom,stub-regulator\0")||!property(&r,"regulator-name",b"pm8998_s4\0")||!cells(&r,"regulator-min-microvolt",&[1_800_000])||!cells(&r,"regulator-max-microvolt",&[1_800_000])||!tree.find_node("/chosen").is_some_and(|c|property(&c,"dross,enchilada-codec-census",b"A6003-WCD-ENUM1\0")){return Err(Error::NotSupported)} }
    let node=tree.find_node("/soc/qcom,lpass@17300000").ok_or(Error::NotSupported)?;
    let cx=tree.find_node("/soc/rpmh-regulator-cxlvl").ok_or(Error::NotSupported)?;
    let regulator=tree.find_node("/soc/rpmh-regulator-cxlvl/regulator-s9-level").ok_or(Error::NotSupported)?;
    let clock=tree.find_node("/soc/qcom,rpmhclk").ok_or(Error::NotSupported)?;
    let phandle=|n:&fdt::node::FdtNode<'_,'_>|n.property("phandle").and_then(|p|p.as_usize())
        .and_then(|v|u32::try_from(v).ok()).filter(|&v|v!=0).ok_or(Error::NotSupported);
    let region=node.property("memory-region").and_then(|p|p.as_usize()).ok_or(Error::NotSupported)?;
    let reserved=tree.find_node("/reserved-memory").ok_or(Error::NotSupported)?;
    let mut regions=reserved.children().filter(|n|n.property("phandle").and_then(|p|p.as_usize())==Some(region));
    let extent=regions.next().ok_or(Error::NotSupported)?;
    if regions.next().is_some() || !property(&extent,"no-map",b"")
        || !extent.reg().is_some_and(|mut r|r.next().is_some_and(|r|r.starting_address as u64==0x8c500000&&r.size==Some(0x1a00000))&&r.next().is_none())
        || !property(&node,"compatible",b"qcom,pil-tz-generic\0") || !cells(&node,"reg",&[0x17300000,0x100])
        || !cells(&node,"qcom,pas-id",&[1]) || !property(&node,"qcom,firmware-name",b"adsp\0")
        || !property(&node,"qcom,proxy-reg-names",b"vdd_cx\0") || !cells(&node,"qcom,vdd_cx-uV-uA",&[385,100000])
        || !cells(&node,"vdd_cx-supply",&[phandle(&regulator)?])
        || !property(&cx,"compatible",b"qcom,rpmh-arc-regulator\0") || !property(&cx,"qcom,resource-name",b"cx.lvl\0")
        || !cells(&regulator,"qcom,set",&[3])
        || !property(&clock,"compatible",b"qcom,rpmh-clk-sdm845\0") || !cells(&clock,"#clock-cells",&[1])
        || !cells(&node,"clocks",&[phandle(&clock)?,0]) || !property(&node,"clock-names",b"xo\0")
        || !property(&node,"qcom,proxy-clock-names",b"xo\0") {
        return Err(Error::NotSupported);
    }
    qcom_aop::register(tree,Load::AdspLoadOn)
}
/// An additive APSS vote for the board-fixed 1.8 V rail. No mode/priority
/// changes or off-votes. Never invent an address if firmware omits the rail.
#[cfg(feature="enchilada-codec-census")]
pub(super) fn codec_supply(db:&Database<'_>)->common::Result<[common::rpmh::Command;2]>{
    let addr=db.find("smpa4")?.require(common::cmd_db::VRM)?.address;
    if addr&15!=0{return Err(common::Error::MalformedDb)}
    Ok([common::rpmh::Command{address:addr,data:1800},common::rpmh::Command{address:addr+4,data:1}])
}
#[cfg(feature="enchilada-codec-clockcheck")]
pub(super) fn codec_clock(db:&Database<'_>)->common::Result<common::rpmh::Command>{let a=db.find("lnbclka2")?.require(common::cmd_db::VRM)?.address;if a&3!=0{return Err(common::Error::MalformedDb)}Ok(common::rpmh::Command{address:a+4,data:1})}
fn verify_guard(guard:&dyn OperationGuard)->Result<(),Error> {
    guard.verify_deadline(crate::time::now_ns(),guard.deadline())
}
fn common_error(error:common::Error)->Error {
    match error {
        common::Error::Timeout(..)|common::Error::ControllerTimeout(..)=>Error::TimedOut,
        common::Error::Busy|common::Error::Poisoned=>Error::Busy,
        common::Error::MalformedDb|common::Error::BadCommand=>Error::InvalidArgs,
        _=>Error::NotSupported,
    }
}
/// Only acquire constructs this value, after the real ADSP-specific AOP ACK
/// and both complete response-required RPMh batches under the actual guard.
pub(super) struct AdspHeld {
    aop:qcom_aop::Receipt,
    rail_ack:u64,
    bandwidth_ack:u64,
}
impl AdspHeld {
    pub(super) fn verify_held(&self)->Result<(),Error> {
        if self.aop.client()!=Load::AdspLoadOn || self.rail_ack==0 || self.rail_ack.checked_add(1)!=Some(self.bandwidth_ack) {
            return Err(Error::AccessDenied);
        }
        qcom_aop::verify(&self.aop)
    }
}
pub(super) fn acquire<R:Registers>(io:&mut R,rsc:&mut Rsc,db:&Database<'_>,guard:&dyn OperationGuard)->Result<AdspHeld,Error> {
    verify_guard(guard)?;
    let plan=Plan::prepare(db).map_err(common_error)?;
    let initial=rsc.completed();
    let expected=initial.checked_add(2).ok_or(Error::NoResources)?;
    // Exact R11 order: separately acknowledged ADSP load-state before proxy
    // CX/XO votes and the CryptoCore0->EBI bandwidth floor. No reset or PAS.
    let aop=qcom_aop::load_on(io,Load::AdspLoadOn,guard)?;
    let result=(|| {
        let mut checked=qcom_aop::GuardedRegisters::new(io,guard);
        rsc.send(&mut checked,plan.rails()).map_err(|e|checked.guard_error().unwrap_or_else(||common_error(e)))?;
        let rail_ack=rsc.completed();
        rsc.send(&mut checked,plan.buses()).map_err(|e|checked.guard_error().unwrap_or_else(||common_error(e)))?;
        verify_guard(guard)?;
        let bandwidth_ack=rsc.completed();
        if bandwidth_ack!=expected || rail_ack!=initial+1 {return Err(Error::Busy);}
        #[cfg(feature="enchilada-codec-census")]
        {let rail=codec_supply(db).map_err(common_error)?;for command in rail{rsc.send(&mut checked,&[command]).map_err(|e|checked.guard_error().unwrap_or_else(||common_error(e)))?;}
            if rsc.completed()!=expected+2{return Err(Error::Busy)}crate::println!("qcom-codec-census: S4A 1800mV enable acknowledged (fixed board rail)");}
        #[cfg(feature="enchilada-codec-clockcheck")]
        {let c=codec_clock(db).map_err(common_error)?;rsc.send(&mut checked,&[c]).map_err(|e|checked.guard_error().unwrap_or_else(||common_error(e)))?;crate::println!("qcom-wcd: lnbclka2 active vote acknowledged; retained until reboot");}
        qcom_aop::verify_guarded(&aop,guard)?;
        crate::println!("qcom-adsp-power: ADSP generation{} CX/XO and sixBCM votes acknowledged",aop.generation());
        Ok(AdspHeld{aop,rail_ack,bandwidth_ack})
    })();
    if result.is_err(){qcom_aop::poison();}
    result
}
